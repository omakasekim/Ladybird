//! Which question stands in a pane (docs/attention.md, "Answering").
//!
//! One question has one id, from the first list that offers it until it is answered or gone. So nothing
//! is read off a screen that is still being drawn: a question is taken from it once it has settled,
//! and stands from then on. What a later look finds is measured against it:
//!
//! - Nobody typed, and the same rows are there: the same question. They may have scrolled, and another
//!   size of the screen may break them in other places.
//! - Nobody typed, and the program has only drawn it again ([`Text::drawn_in`]). From then on it is known
//!   where the question begins, and what stands above it matters only if it was printed since.
//! - It was answered, or somebody typed into the pane: it is used up. While the screen goes on showing it,
//!   the program has not got to the answer yet, or did not want it. A second answer could go to a
//!   question that nobody has seen, so there is none until the program asks again ([`Used::remains`]).
//!   Where that is not certain, because it has only drawn the same once more, it gets [`REACTS`] to go on.
//! - Other rows: the next question. If somebody typed before the first look at it, what was printed
//!   since tells whether the keys were for this one ([`Standing::on_type`]).

use super::{Ask, Cut, FREE_ROWS, Screen, examine};
use lb_term::question::{self, MARKS, is_frame, line_asks, menu, pointer_list, unframed};
use std::borrow::Cow;
use std::time::{Duration, Instant};

/// So many rows above the choices can be part of the question where nothing says where it begins.
/// Further up is what was said before, and another size of the screen shows more or less of that.
const NEAR: usize = 14;
/// So much of what a program printed since the last look or answer is kept at least, to find the question
/// in it.
const KEPT: usize = 64 * 1024;
/// Clears the screen.
const CLEAR: &[u8] = b"\x1b[2J";
/// So much of what was typed is kept, to tell its echo from what the program says.
const TYPED: usize = 4 * 1024;
/// A word of so many bytes says that something else was on the screen: `Done`, `완료`.
const WORD: usize = 4;
/// So long a program has to show what a key did, where what is on the screen can be the question that the key
/// was for, or the next one. After as long without a word, a command counts as one that waits.
const REACTS: Duration = Duration::from_secs(2);

/// The rows that say which question it is, and the screen they are on.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Text {
    /// As they are on the screen, but for what changes there by itself.
    pub rows: Vec<String>,
    /// Which rows of `screen` they are.
    pub of: Vec<usize>,
    /// The same rows to the letter.
    pub full: Vec<String>,
    /// So many of the last ones are the choices, or the line that waits.
    pub own: usize,
    /// Which choice is marked.
    pub mark: String,
    /// A digit chooses the same, whatever is marked. Enter does not.
    pub digits: bool,
    /// It may begin further up than where these rows do.
    pub open: bool,
    /// And there is text above the screen, where that could be.
    pub cut: bool,
    /// The screen has no room left, so what is drawn there can go off its top.
    pub filled: bool,
    /// What stands right above these rows, and so many lines of that above the screen, as far as it is read
    /// ([`Screen::past`]). The first row can be the rest of the last one.
    pub past: Vec<(i64, String)>,
    pub off: usize,
    pub goes_on: bool,
    /// There is more above that.
    pub more: bool,
    /// It is on the other screen ([`Screen::aside`]).
    pub aside: bool,
    /// Some of what was printed since the last look was for another size of the screen, which may have cut it off.
    pub older: bool,
    /// How the program has drawn it, in [`ink`], if not all of that was on the screen: then the rows alone do not say
    /// which question it is.
    pub drawing: Option<String>,
    /// The [`ink`] of what the last look saw of it, if that was less than this. Empty: the screen has got another size
    /// since.
    pub part: Option<String>,
    /// So many of the last rows are the question for certain: the screen shows where it begins, or the program
    /// has drawn them in one piece. The rows above them matter only if they were printed since.
    /// 0: nobody knows, and all of them matter.
    pub sure: usize,
    /// So much of the first one of these stands in front of the question, in bytes of its [`ink`]: the rest of a
    /// long line that the program has not erased.
    pub behind: usize,
    /// The program has drawn those from the top of the screen on, so what was said before can be among them.
    pub whole: bool,
    /// The program had no room for all of it when it drew it the last time, and has left out what belongs to it or can
    /// belong to it: nobody knows whether that is still the same.
    pub short: bool,
    /// Columns and rows of the screen.
    pub size: (usize, usize),
    /// It had another size since: the rows can be broken in other places now, and are counted anew.
    pub resized: bool,
    /// The size that it had when the program has drawn the question the last time. For another one it draws
    /// all of it again.
    pub drawn: (usize, usize),
    /// Everything on the screen, the number that each row has among all lines the pane ever had, and in
    /// which of them the question ends.
    pub screen: Vec<String>,
    pub at: Vec<i64>,
    pub end: usize,
    /// The last row of the question with its number, as the last look found it. `None`: another size has counted the
    /// rows anew.
    pub ends: Option<(i64, String)>,
}

impl Text {
    /// `count` tells two questions with the same words apart.
    pub fn id(&self, count: u64) -> String {
        digest(&count.to_le_bytes(), self.rows.iter().map(String::as_str))
    }

    /// The same for all questions with the same words, whichever choice is marked. Words that nobody sees count as well.
    pub fn wording(&self) -> String {
        let rows = self.rows.iter().map(|r| unmarked(r));
        digest(b"", rows.chain(self.drawing.as_deref()))
    }

    /// Those of `rows`, which are its own, that are the question for certain, or near enough to be.
    fn near<'a>(&self, rows: &'a [String]) -> &'a [String] {
        let unsure = self.own + NEAR;
        last(rows, if self.sure > 0 { self.sure } else { unsure })
    }

    /// Whether something in the rows from `from` on wants an answer itself. The pane waits, so a menu is
    /// one, whatever stands above it.
    fn asks_from(&self, from: usize) -> bool {
        let rows = &self.full[from..];
        let text: Vec<String> = rows.iter().map(|r| unframed(r).to_string()).collect();
        asks(rows, self.size.0) || menu(&text).is_some() || pointer_list(&text).is_some()
    }

    fn other_size(&self, now: &Text) -> bool {
        self.resized || self.size != now.size
    }

    /// Which of the rows is the first that has to be the same.
    fn first(&self) -> usize {
        self.rows.len().saturating_sub(match self.sure {
            0 => self.rows.len(),
            sure => sure,
        })
    }

    /// So much of its [`ink`] is there from a row on, and belongs to the question for certain.
    fn len_from(&self, row: usize) -> usize {
        self.full[row..].iter().map(|r| ink(r).len()).sum()
    }

    fn sure_len(&self) -> usize {
        match self.sure {
            0 => 0,
            _ => (self.len_from(self.first())).saturating_sub(self.behind),
        }
    }

    /// Where `now` shows this question, if nobody has typed since the last look at it.
    fn stands_in(&self, now: &Text, since: &Since) -> Option<Place> {
        // Asked once more below the first one it is another.
        if self.is_above(now, since) {
            return None;
        }
        // So it is if the program had left out something, has room now, and does not draw that. A higher screen can bring it
        // back by itself.
        let less = |p: Piece| p.len < self.needs(now, ink);
        if self.short && !self.left_out(now, since) && now.piece(since).is_none_or(less) {
            return None;
        }
        if let Some(drawn) = now.drawing(since) {
            match self.knows(&drawn, now) {
                // It is the same to the letter, and nobody has to find its first rows on the screen.
                Some(Known::Above) => return self.is_marked_like(now).then_some(drawn.place),
                // Another one can end in the same rows, so nothing of what nobody sees now may be new.
                None if drawn.hidden => return None,
                _ => {}
            }
        }
        // And so it is with more above it than there was.
        let drawn = self.replaced(now, since);
        if drawn.is_some_and(|d| d != Rewrapped::Same) {
            return None;
        }
        let place = match (self.there(now), self.drawn_in(now, since)) {
            (None, _) if self.sure > 0 => None,
            // Perhaps it was only a part of it, like the choices, for what is above them is as it was.
            (Some(there), Some(drawn))
                if there.row < drawn.row && (there.sure || !(there.cut || since.cleared)) =>
            {
                Some(there)
            }
            // Or it is only the end of this one, which asks something else.
            (None, Some(drawn)) if self.goes_on_above(now, drawn) => None,
            (there, drawn) => drawn.or(there),
        };
        let place = place.filter(|p| !self.grown(now, *p, since) && !self.is_less(now, since));
        let cut = Place {
            cut: true,
            ..Place::default()
        };
        place.or_else(|| self.cut_off(now, since).then_some(cut))
    }

    /// Whether `now` has something else above what was drawn there than what stood above these rows before, so that the
    /// first ones of this question are missing in between. A narrower screen has broken what the program had drawn
    /// before, and what it did not erase of that stands there as well.
    fn goes_on_above(&self, now: &Text, drawn: Place) -> bool {
        let inks = |rows: &[String]| -> Vec<String> { rows.iter().map(|r| ink(r)).collect() };
        let rows = inks(&now.full[drawn.row..]).concat();
        let rows = &rows[drawn.behind.min(rows.len())..];
        let all = inks(&self.full).concat();
        let Some(before) = all.strip_suffix(rows).filter(|b| !b.is_empty()) else {
            return false;
        };
        let above = inks(&now.full[..drawn.row]);
        let mut above = above.iter().rev().filter(|r| !r.is_empty());
        let older = above.find(|r| !rows.contains(r.as_str()));
        older.is_some_and(|r| !(before.ends_with(r.as_str()) || r.ends_with(before)))
    }

    /// Where its rows are in `now`, unchanged. They only ever move up, and what stands below them asks
    /// nothing itself.
    fn there(&self, now: &Text) -> Option<Place> {
        if self.other_size(now) {
            return self.flows(now);
        }
        let (first, all, sure) = (self.first(), self.rows.len(), self.sure > 0);
        let len = all - first;
        if len == 0 {
            return now.rows.is_empty().then(Place::default);
        }
        let begins = self.at[self.of[first]];
        let from = now.of.partition_point(|r| now.at[*r] < begins);
        let alike = |a: usize, b: usize| {
            let (old, new) = (&self.full[a], &now.full[b]);
            self.rows[a] == now.rows[b]
                || old == new
                || self.digits && a + self.own >= all && mark_off(old) == mark_off(new)
        };
        // So many of its rows can be seen now, without the last ones that others may have come below.
        let found = (1..=len.min(now.rows.len() - from)).rev().find(|n| {
            (1..=*n).all(|up| alike(all - up, from + n - up))
                // Rows can only be missing at its top if they have scrolled off the screen.
                && (*n == len || now.cut || now.at.first() > self.at.first())
                && !now.asks_from(from + n)
        });
        let place = found.map(|n| Place {
            row: from,
            behind: self.behind,
            sure,
            cut: n < len,
        });
        place.or_else(|| self.flows(now).filter(|_| sure))
    }

    /// Where its rows are at the end of `now`, wherever they are broken.
    fn flows(&self, now: &Text) -> Option<Place> {
        let sure = self.sure > 0;
        let place = |row, behind, cut| Place {
            row,
            behind,
            sure,
            cut,
        };
        match rewrapped(self, self.first(), now) {
            Rewrapped::Same => Some(place(0, 0, false)),
            // Rows of it are above the screen now, if it may begin there.
            Rewrapped::Longer => now.open.then(|| place(0, 0, true)),
            Rewrapped::Shorter { rows, inside } => {
                let row = now.with_text(rows)?;
                if !sure {
                    return (!inside || self.goes_on).then(|| place(row, 0, false));
                }
                // In front of it in the same row can only be what stood there before.
                let known = self.behind > 0 && self.full[self.first()] == now.full[row];
                let behind = if inside { self.behind } else { 0 };
                (now.open && (!inside || known)).then(|| place(row, behind, false))
            }
            Rewrapped::Differs => None,
        }
    }

    /// How this question compares to what the program has drawn after it has cleared the screen, if that ends in
    /// the same choices. A small screen has no room for all of it, so the difference cannot always be seen.
    fn replaced(&self, now: &Text, since: &Since) -> Option<Rewrapped> {
        let end = self.drawn_last(since).filter(|_| since.cleared)?;
        let inks: Vec<String> = self.rows.iter().map(|r| ink(r)).collect();
        // Up to there digits and symbols do not count ([`super::covered`]).
        let loose = (0..inks.len()).rfind(|i| self.rows[*i] != self.full[*i]);
        let loose = loose.map_or(0, |i| inks[..=i].concat().len());
        let text = inks.concat();
        let drawn = since.last_drawing(end);
        let (mut rest, mut from) = (text.as_str(), drawn.len());
        while let Some(run) = drawn[..from].last().filter(|_| !rest.is_empty()) {
            let alike = rest.strip_suffix(run.ink.as_str());
            let near = || rest.strip_suffix(letters(&run.ink).as_str());
            let Some(before) = alike.or_else(|| near().filter(|_| rest.len() <= loose)) else {
                return Some(Rewrapped::Differs);
            };
            (rest, from) = (before, from - 1);
        }
        // What was said before the question can stand above it, where the screen shows where it begins, and
        // more of it where not all could be seen.
        let whole = self.open && (self.sure == self.rows.len() || !self.cut);
        if from > 0 {
            return Some(match whole {
                true => Rewrapped::Shorter {
                    rows: from,
                    inside: false,
                },
                false => Rewrapped::Same,
            });
        }
        // Some of what belongs to it was not drawn. Where nobody knows what does, what was said above it may be gone
        // now that the program draws it for another size. But it can only begin below an empty row.
        let missing = match self.sure {
            0 if self.drawn == now.size => !rest.is_empty(),
            0 => {
                let (mut upto, mut above) = (0, inks.iter());
                let row = above.find(|r| {
                    upto += r.len();
                    upto >= rest.len()
                });
                let next = above.next();
                !rest.is_empty()
                    && (upto > rest.len() || row.is_some() && next.is_some_and(|r| !r.is_empty()))
            }
            _ => rest.len() > inks[..self.first()].concat().len(),
        };
        Some(if missing && !self.crops(now, since) {
            Rewrapped::Differs
        } else {
            Rewrapped::Same
        })
    }

    /// Whether the program can have left out something in `now` because this size has no room for it. Then all of the screen
    /// was drawn in one go, and none of it went off the top. That holds for one that puts each row in its place and for
    /// one that prints them one below the other: both can drop the first ones. All of the other screen is its own.
    fn crops(&self, now: &Text, since: &Since) -> bool {
        let other = self.drawn != now.size;
        if since.runs.is_empty() || !(other || self.part.is_some()) || now.has_gap() {
            return false;
        }
        match now.piece(since) {
            Some(piece) if now.loses(since, &piece) => false,
            Some(_) if now.aside && other => true,
            Some(piece) => now.fills(since, &piece),
            None => now.aside && other,
        }
    }

    /// Whether the program would have had room for more rows than it has drawn.
    fn has_gap(&self) -> bool {
        let empty: Vec<bool> = self.screen.iter().map(|r| r.trim().is_empty()).collect();
        !self.filled || empty.windows(FREE_ROWS).any(|rows| rows.iter().all(|e| *e))
    }

    /// Whether all of the screen above this `piece` was drawn with it. What stands there from before was said before, or an
    /// older drawing has left it there.
    fn fills(&self, since: &Since, piece: &Piece) -> bool {
        let drawn = since.last_drawing(piece.end);
        let others = &drawn[..drawn.len().saturating_sub(piece.end - piece.from)];
        let mut above = self.full[..piece.place.row].iter().rev().map(|r| ink(r));
        let row = above.find(|r| !r.is_empty());
        let along = |row| besides(others, &[row]).len() < others.len();
        piece.place.behind == 0 && row.is_none_or(along)
    }

    /// So much of its end has to be the same in `now`: what belongs to it, or can belong to it. Where nothing shows how it
    /// begins, those are the rows that are near enough. `part`: what counts of a row.
    fn needs(&self, now: &Text, part: fn(&str) -> String) -> usize {
        let len = |rows: &[String]| rows.iter().map(|r| part(r).len()).sum::<usize>();
        let sure = len(&self.rows[self.first()..]);
        if self.sure > 0 && !self.whole {
            return sure.saturating_sub(self.behind);
        }
        let near = [&self.rows, &now.rows].map(|rows| match rows.len() >= self.own + NEAR {
            true => len(last(rows, self.own + NEAR)),
            false => usize::MAX,
        });
        near.into_iter().fold(sure, usize::min)
    }

    /// Whether `now` ends as this one, and something is missing there that has to be the same.
    fn lacks(&self, now: &Text) -> bool {
        let [old, new] = [self, now].map(|t| ink(&t.rows.concat()));
        let alike = old.bytes().rev().zip(new.bytes().rev());
        let alike = alike.take_while(|(a, b)| a == b).count();
        // Very low screens do not even have room for the choices.
        let own = ink(&last(&self.rows, self.own).concat());
        alike >= own.len().min(new.len()).max(1) && alike < self.needs(now, ink)
    }

    /// Whether the program has drawn less than what belongs to it, or can, although it had room for that. Nobody knows then
    /// whether that was only what had been said before.
    fn is_less(&self, now: &Text, since: &Since) -> bool {
        let less = |piece: Piece| {
            now.fills(since, &piece) && !now.loses(since, &piece) && !self.crops(now, since)
        };
        self.lacks(now) && now.piece(since).is_some_and(less)
    }

    /// [`Text::short`] for what stands in `now`.
    fn left_out(&self, now: &Text, since: &Since) -> bool {
        self.is_missing(self.lacks(now), now, since)
    }

    /// Whether the program has left out what `now` `lacks`, or had done that before.
    fn is_missing(&self, lacks: bool, now: &Text, since: &Since) -> bool {
        if lacks && self.crops(now, since) {
            return true;
        }
        // That stays so until the program draws it for another size, or with room to spare. On a screen that keeps them, a
        // higher pane brings its rows back by itself, whatever is asked now.
        let whole = |p: Piece| self.drawn != now.size || now.has_gap() && now.fills(since, &p);
        self.short && (lacks || !now.aside) && !now.piece(since).is_some_and(whole)
    }

    /// Whether `now` shows nothing but the end of this one, between rows that stay above and below it, and the program has
    /// left out the others: it can be the end of another one. `part`: what counts of a row.
    fn only_end(&self, now: &Text, since: &Since, part: fn(&str) -> String) -> bool {
        let rows = |t: &Text| -> Vec<String> {
            let rows = t.rows.iter().map(|r| part(r));
            rows.filter(|r| !r.is_empty()).collect()
        };
        let [old, new] = [self, now].map(rows);
        let (all, need) = (old.concat(), self.needs(now, part));
        let top = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        // On a low screen nothing may stand between it and those below, so that they look like a part of it.
        let below = part(&self.screen.get(self.end + 1..).unwrap_or(&[]).concat());
        let end = (0..=top).any(|n| {
            let rest = new[n..].concat();
            let rest = rest.strip_suffix(&below).unwrap_or(&rest);
            rest.len() < need && all.ends_with(rest)
        });
        end && self.is_missing(true, now, since)
    }

    /// All that `now` shows of it is its end, and that can be the end of another one.
    fn is_short(&mut self, now: &Text, since: &Since) {
        if now.piece(since).is_some() {
            self.drawn = now.size;
        }
        self.part = Some(ink(&now.rows.concat()));
        (self.short, self.ends) = (true, now.ends.clone());
    }

    /// Whether something else was `printed` since the last look than what the screen has shown then and shows `now`.
    fn is_between(&self, now: &Text, printed: &[u8]) -> bool {
        let known = [&self.screen, &self.full, &now.screen].map(|rows| letters(&rows.concat()));
        let mut printed = texts(printed).into_iter().map(|p| letters(&p));
        printed.any(|p| p.len() >= WORD && !known.iter().any(|k| k.contains(&p)))
    }

    /// Whether it has more rows than there are in `now` down to where the question ends and in the empty ones below.
    fn has_no_room(&self, now: &Text) -> bool {
        let below = now.screen.get(now.end + 1..).unwrap_or(&[]);
        let below = below.iter().filter(|r| !r.trim().is_empty()).count();
        self.rows.len() - self.first() > now.size.1.saturating_sub(below)
    }

    /// Whether `now` shows what a smaller size has left of it: the other screen (`ESC [ ? 1049 h`) loses what does not
    /// fit, until the program draws it again. So far it has printed nothing there.
    fn cut_off(&self, now: &Text, since: &Since) -> bool {
        if !self.other_size(now) || !since.all {
            return false;
        }
        let inks = |t: &Text| -> Vec<String> { t.full.iter().map(|r| ink(r)).collect() };
        let (old, new) = (inks(self), inks(now));
        let printed = |(row, ink): (&String, &String)| {
            !ink.is_empty() && since.runs.iter().any(|run| run.touches(row, ink))
        };
        if now.full.iter().zip(&new).any(printed) {
            return false;
        }
        // From the last row up each one has left something, until the screen ends.
        let left = new.iter().zip(&now.full).rev();
        let mut left = left.filter(|(r, _)| !r.is_empty()).peekable();
        let mut some = left.peek().is_some();
        let rows = old.iter().zip(&self.full).rev();
        for (row, full) in rows.filter(|(r, _)| !r.is_empty()) {
            let mut rest = row.as_str();
            some &= left.peek().is_none_or(|(r, _)| rest.contains(r.as_str()));
            while let Some((i, new)) = left
                .peek()
                .and_then(|(r, new)| Some((rest.rfind(r.as_str())?, new)))
            {
                // A mark can move by itself, and Enter takes what is marked.
                some &= i > 0 || self.digits || mark_of(new) == mark_of(full);
                rest = &rest[..i];
                left.next();
            }
        }
        some && left.peek().is_none()
    }

    /// Where in `now` the program has drawn this question again, or a part of it with all of the choices. As
    /// long as nobody knows where it begins, that counts only if the program had to draw all of it: it
    /// has cleared the screen before, or the screen has got another size since the last time. What stands above
    /// is older then: a higher screen brings back what was cleared, with the last drawings of the
    /// question itself, and a program that erases as many rows as it has printed leaves some of them
    /// where a narrow screen has broken them.
    fn drawn_in(&self, now: &Text, since: &Since) -> Option<Place> {
        if !(self.sure > 0 || since.cleared || self.drawn != now.size) {
            return None;
        }
        let piece = now.piece(since)?;
        let mut place = piece.place;
        let mut drawn = now.clone();
        drawn.skip(place.row);
        (drawn.sure, drawn.behind) = (drawn.rows.len(), place.behind);
        match rewrapped(self, 0, &drawn) {
            Rewrapped::Same | Rewrapped::Longer => {}
            Rewrapped::Shorter { .. } | Rewrapped::Differs => return None,
        }
        // The screen has no room for all that was drawn.
        place.cut |= self.piece(since).is_some_and(|whole| whole.len > piece.len);
        Some(place)
    }

    /// How the program has drawn this question since the last look, if it has.
    fn drawing(&self, since: &Since) -> Option<Drawing> {
        let piece = self.piece(since)?;
        // Where the screen shows how it begins, what was printed before that does not matter.
        let hidden = (self.open || self.older) && self.loses(since, &piece);
        let place = Place {
            cut: piece.place.cut || hidden,
            ..piece.place
        };
        let drawn = since.last_drawing(piece.end).iter();
        Some(Drawing {
            place,
            ink: drawn.map(|r| r.ink.as_str()).collect(),
            all: since.all,
            hidden,
        })
    }

    /// Whether the same choices are marked, as far as both of them show it, or a digit chooses.
    fn is_marked_like(&self, now: &Text) -> bool {
        // So much of the text is there from each marked row on, wherever its rows are broken.
        let marks = |t: &Text| -> Vec<(char, usize)> {
            let mut len = 0;
            let rows = t.full.iter().rev().filter_map(|r| {
                len += ink(r).len();
                Some((mark_of(r)?, len))
            });
            rows.collect()
        };
        let len = self.len_from(0).min(now.len_from(0));
        let [old, new] = [self, now].map(|t| {
            let mut marks = marks(t);
            marks.retain(|(_, n)| *n <= len);
            marks
        });
        self.digits || old == new
    }

    /// Whether some of what the program has drawn with this `piece` is not on the screen because that has no room for
    /// it, or can be: it went off the top, or another size has cut it off.
    fn loses(&self, since: &Since, piece: &Piece) -> bool {
        let inks = |rows: &[String]| -> Vec<String> { rows.iter().map(|r| ink(r)).collect() };
        // What is not in the piece can stand in other rows: those of a footer that was drawn first.
        let above = self.of.get(piece.place.row).map_or(0, |r| *r);
        let mut others = inks(&self.screen[..above]);
        others.extend(inks(self.screen.get(self.end + 1..).unwrap_or(&[])));
        if let Some(row) = self.screen.get(above).filter(|_| piece.place.behind > 0) {
            others.push(ink(&row[..after(row, piece.place.behind)]));
        }
        let drawn = since.last_drawing(piece.end);
        let missing = drawn.len().saturating_sub(piece.end - piece.from);
        let gone = besides(&drawn[..missing], &others);
        if self.older {
            return !(since.all && gone.is_empty());
        }
        if !since.all && since.feeds {
            return self.filled;
        }
        if self.off > 0 {
            // It stands there, or begins there and goes on on the screen.
            let past = self.past(self.off);
            let all = format!("{past}{}", inks(&self.screen).concat());
            let mut at = gone.iter().filter_map(|run| all.find(&run.ink));
            return at.any(|i| i < past.len());
        }
        // Nothing is kept of what goes off. Then the first row is new, unless it stays where it is while the others
        // go up below it. A program that puts each row in its place loses none.
        let first = self.screen.iter().map(|r| ink(r)).find(|r| !r.is_empty());
        let first = first.unwrap_or_default();
        let new = |run: &Run| first.contains(&run.ink) || run.ink.contains(&first);
        self.filled
            && since.feeds
            && !gone.is_empty()
            && (since.region || since.runs.iter().any(new))
    }

    /// The [`ink`] of the first `n` lines that stand above.
    fn past(&self, n: usize) -> String {
        self.past[..n].iter().map(|(_, r)| ink(r)).collect()
    }

    /// Whether all of what is drawn in `now` was there before, to the letter: at the end of its rows or of what had
    /// gone off above them, or drawn when the screen had no room for it. Nothing may be missing of what belongs to it
    /// for certain, unless there is no room for that. What nobody has read further up can not be compared.
    fn knows(&self, drawn: &Drawing, now: &Text) -> Option<Known> {
        let whole = drawn.ink.len() >= self.sure_len();
        if drawn.all && self.drawing.as_ref() == Some(&drawn.ink) {
            return (whole || drawn.hidden || self.has_no_room(now)).then_some(Known::Above);
        }
        let rows: String = self.full.iter().map(|r| ink(r)).collect();
        if rows.is_empty() {
            return None;
        }
        if rows.ends_with(&drawn.ink) {
            return whole.then_some(Known::Rows);
        }
        let known = self.past(self.past.len()) + &rows;
        let alike = known.bytes().rev().zip(drawn.ink.bytes().rev());
        let alike = alike.take_while(|(a, b)| a == b).count();
        let same = alike == drawn.ink.len() || self.more && alike == known.len();
        // For another size a program breaks and cuts off in other places what was said before.
        let near =
            || self.open && self.drawn != now.size && self.near_len().is_some_and(|n| alike >= n);
        (same || near()).then_some(Known::Above)
    }

    /// So many bytes of the [`ink`] at the end of all that is known are near enough to the choices to be the question,
    /// where nothing says how it begins. `None`: that is all of it, and there may be more.
    fn near_len(&self) -> Option<usize> {
        let rows = self.past.iter().map(|(_, r)| r).chain(&self.full);
        let mut len = 0;
        let rows = rows.rev().map(|r| ink(r).len()).filter(|n| *n > 0);
        let mut upto = rows.map(|n| {
            len += n;
            len
        });
        upto.nth(self.own + NEAR - 1)
    }

    /// Whether it is known how this one began, and what is drawn in `now` begins in another way where nobody sees it.
    fn hides_another(&self, now: &Text, since: &Since) -> bool {
        let known = self.drawing.is_some() || self.off > 0 || !self.filled;
        let other = |d: Drawing| d.hidden && d.all && self.knows(&d, now).is_none();
        known && now.drawing(since).is_some_and(other)
    }

    /// Nobody has seen this one before. If it was not drawn in full, that says which one it is. `count`: more was
    /// printed than can be compared, so it is like no other.
    fn is_new(&mut self, since: &Since, count: u64) {
        let hidden = self.drawing(since).filter(|d| d.hidden);
        self.drawing = hidden.map(|d| if d.all { d.ink } else { count.to_string() });
    }

    /// Its [`ink`], and how much of that belongs to the choices.
    fn inked(&self) -> (String, usize) {
        let text: String = self.full.iter().map(|r| ink(r)).collect();
        let own = last(&self.full, self.own).iter().map(|r| ink(r).len());
        (text, own.sum::<usize>().max(1))
    }

    /// What was printed in one go up to the end of `runs`: so much of the `text` is left above it, and that is the first
    /// one that is all in it.
    fn above(&self, text: &str, runs: &[Run]) -> (usize, usize) {
        let (mut rest, mut from) = (text, runs.len());
        while let Some(run) = runs[..from].last().filter(|_| !rest.is_empty()) {
            if let Some(before) = rest.strip_suffix(run.ink.as_str()) {
                (rest, from) = (before, from - 1);
            } else {
                if self.of.first() == Some(&0) && run.ink.ends_with(rest) {
                    // The screen begins in the middle of it.
                    rest = "";
                }
                break;
            }
        }
        (rest.len(), from)
    }

    /// In front of which run the program was done with all of the choices the last time.
    fn drawn_last(&self, since: &Since) -> Option<usize> {
        let (text, own) = self.inked();
        let drawn = |end: &usize| text.len() - self.above(&text, &since.runs[..*end]).0 >= own;
        (1..=since.runs.len()).rev().find(drawn)
    }

    /// The longest piece that the program has printed in one go and that goes from some place in these rows
    /// to their end, with all of the choices.
    fn piece(&self, since: &Since) -> Option<Piece> {
        let (text, own) = self.inked();
        let mut best: Option<(usize, bool, usize, usize)> = None;
        for end in 1..=since.runs.len() {
            let (above, from) = self.above(&text, &since.runs[..end]);
            // The last one, if there are several.
            if text.len() - above >= own && best.is_none_or(|(b, ..)| above <= b) {
                best = Some((above, above == 0 && from > 0 && self.cut, from, end));
            }
        }
        let (mut above, mut cut, mut from, end) = best?;
        // Drawn several times, only the last one is the question. The others can stand above it.
        let drawn = since.last_drawing(end);
        let len = drawn.iter().map(|r| r.ink.len()).sum();
        if let Some(others) = text.len().checked_sub(len).filter(|n| *n >= above) {
            (above, cut, from) = (others, false, end - drawn.len());
        }
        let (mut row, mut behind) = (0, above);
        while let Some(len) = self.full.get(row).map(|r| ink(r).len()) {
            if behind < len {
                break;
            }
            (row, behind) = (row + 1, behind - len);
        }
        let place = Place {
            row,
            behind,
            sure: true,
            cut,
        };
        let len = text.len() - above;
        Some(Piece {
            place,
            len,
            from,
            end,
        })
    }

    /// Whether the program has printed something since the last look that stands right above the question in
    /// `now`: then it is a part of another one, unless the screen shows that this one begins below it.
    fn grown(&self, now: &Text, place: Place, since: &Since) -> bool {
        let begins = place.row == 0 && !now.open;
        let Some(row) = now.of.get(place.row).copied().filter(|_| !begins) else {
            return false;
        };
        let inks = |rows: &[String]| -> Vec<String> { rows.iter().map(|r| ink(r)).collect() };
        let mut question = now.screen[row..=now.end].to_vec();
        let start = after(&question[0], place.behind);
        let front = question[0][..start].to_string();
        question[0].drain(..start);
        let (old, below) = (inks(&self.screen), inks(&now.screen[now.end + 1..]));
        let mut others = besides(&since.runs, &inks(&question));
        others.retain(|run| !below.iter().any(|r| r.contains(&run.ink)));
        let above = now.screen[row.saturating_sub(NEAR)..row].iter();
        above.chain([&front]).any(|r| {
            let ink = ink(r);
            !(ink.is_empty() || old.contains(&ink))
                && (!since.all || others.iter().any(|run| run.touches(r, &ink)))
        })
    }

    /// The row behind so many others with text.
    fn with_text(&self, others: usize) -> Option<usize> {
        let text = |r: &String| !unframed(r).trim().is_empty();
        let mut rows = self.rows.iter().enumerate().filter(|(_, r)| text(r));
        rows.nth(others).map(|(i, _)| i)
    }

    /// So many of the first rows are none of it.
    fn skip(&mut self, n: usize) {
        self.rows.drain(..n);
        let rows = self.of.drain(..n).zip(self.full.drain(..n));
        self.past.extend(rows.map(|(i, r)| (self.at[i], r)));
        self.goes_on &= n == 0;
    }

    /// It is known where it begins, unless that is where the screen does: then it is only known that it is not further up.
    fn begins_at(&mut self, place: Place) {
        let sure = self.rows.len() - place.row;
        if sure > self.sure {
            (self.sure, self.behind) = (sure, place.behind);
            self.whole = place.row == 0;
        }
    }

    /// The question stands in `now`, at this place. Returns whether all that is known of it can be seen
    /// there: a small screen has no room for all of its rows.
    fn moves_to(&mut self, mut now: Text, place: Place, since: &Since) -> bool {
        let all = self.sure > 0 || since.cleared || self.drawn != now.size;
        let drawing = now.drawing(since);
        let drawn = drawing.as_ref().map_or(self.drawn, |_| now.size);
        let (crops, short) = (self.crops(&now, since), self.left_out(&now, since));
        let len = |t: &Text| words(&t.rows.concat()).len();
        let shorter = len(&now) < len(self);
        // Some of what belongs to it is not there. Or it can be missing, as it was the last time.
        let part = match &drawing {
            Some(d) => d.all && self.drawing.as_ref() == Some(&d.ink) || crops,
            None => self.part.is_some(),
        };
        let there = now.len_from(place.row).saturating_sub(place.behind);
        let less = short || self.sure_len() > there || shorter && part;
        // How it is drawn then stays known, unless that is not all of it.
        let part = drawing.filter(|d| d.all && !crops && (d.hidden || less));
        let drawing = part.map(|d| d.ink).or_else(|| self.drawing.take());
        if place.cut || less || !place.sure && (shorter || now.cut && !self.cut) {
            // What was drawn is perhaps more than what can be seen.
            if let Some(Piece { place: p, .. }) = self.piece(since).filter(|_| all && !crops) {
                let sure = self.rows.len() - p.row - usize::from(p.behind > 0);
                if sure > self.sure {
                    (self.sure, self.behind) = (sure, 0);
                    self.whole = p.row == 0;
                }
            }
            (self.drawn, self.drawing, self.ends) = (drawn, drawing, now.ends);
            self.short = short;
            let seen = &now.rows[place.row + usize::from(place.behind > 0)..];
            self.part = Some(ink(&seen.concat()));
            return false;
        }
        if place.sure {
            now.begins_at(place);
            now.whole &= self.sure == 0 || self.whole;
        } else if !self.cut {
            // All of it could be seen before, so the rows that are new above it are none of it.
            now.skip(place.row);
            now.cut = false;
        }
        (now.drawn, now.drawing, now.short) = (drawn, drawing, short);
        *self = now;
        true
    }

    /// Whether `now` is what this question leaves on the screen while its program does nothing more: the
    /// same words, however they are marked and broken into rows, behind them what was `typed`, and
    /// nothing below that asks. What is new above the rows that count can be what the program says to the
    /// answer.
    fn still(&self, now: &Text, typed: &str) -> bool {
        // Above a gap only the letters count, and with more below it the gap is another one.
        self.is_left(&self.rows, now, &now.rows, typed)
            || self.is_left(&self.full, now, &now.full, typed)
    }

    /// The same for its `rows` and those of `now`, both in the same form.
    fn is_left(&self, rows: &[String], now: &Text, now_rows: &[String], typed: &str) -> bool {
        let old = words(&self.near(rows).concat());
        let least = words(&last(rows, self.own).concat()).len().max(1);
        let new: Vec<String> = now_rows.iter().map(|r| words(r)).collect();
        let all = new.concat();
        // It begins where a row does: behind it in the same row stands another one.
        let begins: Vec<usize> = new
            .iter()
            .scan(0, |upto, r| Some(std::mem::replace(upto, *upto + r.len())))
            .collect();
        let mut there = all.rmatch_indices(&old).map(|(i, _)| i);
        let there = there.find(|i| self.other_size(now) || begins.contains(i));
        let end = match there {
            _ if old.is_empty() => 0,
            Some(i) => i + old.len(),
            None => {
                // Its first rows are above the screen now.
                let rest = old.char_indices().map(|(i, _)| &old[i..]);
                let mut rest = rest.take_while(|t| t.len() >= least);
                let Some(t) = rest.find(|t| all.starts_with(t)) else {
                    return false;
                };
                t.len()
            }
        };
        let echo = all[end..].chars().zip(typed.chars());
        let echo = echo.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8());
        let end = end + echo.sum::<usize>();
        let mut rest = begins.iter().zip(&new);
        let Some(i) = rest.position(|(from, r)| from + r.len() > end) else {
            return true;
        };
        let mut below = now_rows[i..].to_vec();
        below[0] = behind(&below[0], end - begins[i].min(end)).to_string();
        !asks(&below, now.size.0)
    }

    /// Whether all of it is in `now`, but something new has come between its rows, or between it and what stood above
    /// it: which of the two is not known as long as nobody knows where it begins.
    fn is_parted(&self, now: &Text) -> bool {
        if self.sure > 0 {
            return false;
        }
        let text = |rows: &[String]| -> Vec<String> {
            let rows = rows.iter().map(|r| words(r));
            rows.filter(|r| !r.is_empty()).collect()
        };
        let (old, new) = (text(self.near(&self.full)), text(&now.full));
        let alike = old.iter().rev().zip(new.iter().rev());
        let alike = alike.take_while(|(a, b)| a == b).count();
        let above = &new[..new.len() - alike];
        // The row that stood on top of those that are as they were is further up.
        alike >= text(last(&self.full, self.own)).len().max(1)
            && old
                .iter()
                .rev()
                .nth(alike)
                .is_some_and(|r| above.contains(r))
    }

    /// Whether this one still stands where it was, and `now` asks something further down.
    fn is_above(&self, now: &Text, since: &Since) -> bool {
        // What a program prints below may just be its work.
        if !now.asks_from(now.rows.len().saturating_sub(now.own)) {
            return false;
        }
        // It was printed once more, and the program did not go up for that.
        if since.feeds && !(since.up || since.cleared) && now.piece(since).is_some() {
            return true;
        }
        let Some((at, last)) = &self.ends else {
            return false;
        };
        let first = now.at.get((now.end + 1).saturating_sub(now.own));
        let there = now.at.iter().position(|a| a == at);
        let there = there.and_then(|i| now.screen.get(i)).or_else(|| {
            // Above a low screen. What was cleared is there as well, but the program has drawn it again.
            let past = now.past.iter().filter(|_| !since.cleared);
            past.rev().find(|(a, _)| a == at).map(|(_, r)| r)
        });
        first > Some(at) && there.is_some_and(|r| unmarked(r).starts_with(unmarked(last)))
    }

    /// Whether only the numbers in it are others: a time that runs down makes no other question of it,
    /// though another id, for the number may be what matters.
    fn reads_like(&self, now: &Text) -> bool {
        let rest = |t: &Text| -> String {
            let dropped =
                |c: char| c.is_numeric() || c.is_whitespace() || is_frame(c) || MARKS.contains(&c);
            let near = t.near(&t.rows).iter().flat_map(|r| r.chars());
            near.filter(|c| !dropped(*c)).collect()
        };
        let (old, new) = (rest(self), rest(now));
        old == new || self.sure > 0 && new.ends_with(&old)
    }

    /// The rows from this one on in one piece, with a line break where a row ends; `off`: without the marks of the
    /// choices.
    fn flow(&self, from: usize, off: bool) -> String {
        let (above, begins) = (self.rows.len().saturating_sub(self.own), self.first());
        let mut out = String::new();
        for (i, row) in self.rows.iter().enumerate().skip(from) {
            let row = if i == begins && row == &self.full[i] {
                &row[after(row, self.behind)..]
            } else {
                row
            };
            let row = if off && i >= above {
                Cow::Owned(mark_off(row))
            } else {
                Cow::Borrowed(row)
            };
            let row = unframed(&row).trim();
            if !(row.is_empty() || out.is_empty()) {
                out.push('\n');
            }
            out.push_str(row);
        }
        out
    }
}

fn digest<'a>(first: &[u8], rows: impl Iterator<Item = &'a str>) -> String {
    let mut hashed = first.to_vec();
    for row in rows {
        hashed.extend_from_slice(row.as_bytes());
        hashed.push(b'\n');
    }
    let mut hex = crate::share::sha256_hex(&hashed);
    hex.truncate(24);
    hex
}

/// Where a question stands on a screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Place {
    /// The first of the rows that is as it was, and how much of it stands in front ([`Text::behind`]).
    row: usize,
    behind: usize,
    /// From there on it is the question for certain ([`Text::sure`]).
    sure: bool,
    /// Its first rows are above the screen.
    cut: bool,
}

/// Something that was printed in one go.
#[derive(Clone, Copy, Debug)]
struct Piece {
    place: Place,
    /// In bytes of its [`ink`].
    len: usize,
    /// The first one of [`Since::runs`] that is all in it, and the one in front of which it ends.
    from: usize,
    end: usize,
}

/// How a program has drawn a question.
#[derive(Clone, Debug)]
struct Drawing {
    place: Place,
    /// What it has printed up to where the question ends ([`Since::last_drawing`]).
    ink: String,
    /// That is all of it, and not only what is kept.
    all: bool,
    /// Some of that is not on the screen, or may not be, and can belong to the question.
    hidden: bool,
}

/// Where all of a drawing was before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
    /// In the rows of the question.
    Rows,
    /// Its first rows were not on the screen.
    Above,
}

/// How a text compares to another one, from the end up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rewrapped {
    /// They are the same, or are for as many rows as can matter.
    Same,
    /// The other one goes on above where this one begins: with so many rows with text, and perhaps in the
    /// middle of the next.
    Shorter {
        rows: usize,
        inside: bool,
    },
    /// This one goes on above where the other begins.
    Longer,
    Differs,
}

/// Compares a text from its row `from` on to another one, but for where their rows are broken. Where one of
/// them has a break, the other may have one too, a space, or nothing (in a long path); anywhere else a
/// space counts.
fn rewrapped(a: &Text, from: usize, b: &Text) -> Rewrapped {
    let off = a.digits && b.digits;
    let (x, y) = (a.flow(from, off), b.flow(0, off));
    let (mut x, mut y) = (x.as_str(), y.as_str());
    if x.is_empty() != y.is_empty() {
        // Nothing of it is left, and nothing says that it only is further up. And what comes where there was
        // nothing is new.
        return Rewrapped::Differs;
    }
    // From the end, where the question is. Its first rows may be above one of the screens.
    let mut rows = 0;
    loop {
        match (x.chars().next_back(), y.chars().next_back()) {
            (None, None) => return Rewrapped::Same,
            (None, Some(c)) => {
                return Rewrapped::Shorter {
                    rows: y.matches('\n').count(),
                    inside: c != '\n',
                };
            }
            (Some(_), None) => return Rewrapped::Longer,
            (Some(p), Some(q)) if p == '\n' || q == '\n' => {
                rows += usize::from(p == '\n');
                (x, y) = (x.trim_end(), y.trim_end());
            }
            (Some(p), Some(q)) if p == q => {
                (x, y) = (&x[..x.len() - p.len_utf8()], &y[..y.len() - q.len_utf8()]);
            }
            _ if a.open && b.open && rows >= a.own + NEAR => return Rewrapped::Same,
            _ => return Rewrapped::Differs,
        }
    }
}

/// So many of the last ones are all of it, if it is the same again and again, wherever its rows are broken. All of
/// them, if it is not.
fn period(runs: &[Run]) -> usize {
    let first = runs.first().map_or("", |r| r.ink.as_str());
    let begins = |r: &Run| r.ink.starts_with(first) || first.starts_with(&r.ink);
    if !runs.iter().skip(1).any(begins) {
        return runs.len();
    }
    let text: Vec<u8> = runs.iter().flat_map(|r| r.ink.bytes()).collect();
    // So many bytes up to each one are also those that the text begins with.
    let mut alike = vec![0; text.len()];
    for i in 1..text.len() {
        let mut n: usize = alike[i - 1];
        while n > 0 && text[i] != text[n] {
            n = alike[n - 1];
        }
        alike[i] = n + usize::from(text[i] == text[n]);
    }
    let len = text.len() - alike.last().copied().unwrap_or(0);
    if text.len().checked_rem(len) != Some(0) {
        return runs.len();
    }
    // The last one begins where a run does.
    let mut upto = 0;
    let mut last = runs.iter().rev().map(|r| {
        upto += r.ink.len();
        upto
    });
    last.position(|n| n == len).map_or(runs.len(), |n| n + 1)
}

/// Those of `runs` that do not make up one of these whole `rows`.
fn besides<'a>(runs: &'a [Run], rows: &[String]) -> Vec<&'a Run> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < runs.len() {
        // So many of them are this row.
        let makes = |row: &String| {
            let mut rest = row.as_str();
            let used = runs[i..].iter().take_while(|run| {
                let left = rest.strip_prefix(run.ink.as_str());
                rest = left.unwrap_or(rest);
                left.is_some()
            });
            let used = used.count();
            if rest.is_empty() { used } else { 0 }
        };
        match rows.iter().map(makes).max().unwrap_or(0) {
            0 => {
                out.push(&runs[i]);
                i += 1;
            }
            n => i += n,
        }
    }
    out
}

fn last(rows: &[String], n: usize) -> &[String] {
    &rows[rows.len().saturating_sub(n)..]
}

/// Whether there is a question in these rows.
fn asks(rows: &[String], cols: usize) -> bool {
    question::find(rows, cols).is_some() || rows.last().is_some_and(|l| line_asks(unframed(l)))
}

/// So many bytes the echo of these keys can have: Enter and ^C take two.
fn echo_of(keys: &[u8]) -> usize {
    let keys = &keys[..keys.len().min(TYPED)];
    keys.len() + keys.iter().filter(|b| b.is_ascii_control()).count()
}

/// Whether the `printed` bytes since the last key can be an `echo` of what was typed, and are too few to have
/// drawn the question in `now`: then it was there before that key.
fn only_echo(printed: usize, echo: usize, now: &Text) -> bool {
    let own = || words(&last(&now.rows, now.own).concat()).len();
    printed == 0 || printed <= echo && printed < own()
}

/// Whether all of these rows are among what was `printed`. Marks can be printed on their own, so they count only
/// where there is nothing else, as in a prompt.
fn shows(printed: &[String], rows: &[String]) -> bool {
    let bare = rows.iter().all(|r| words(r).is_empty());
    let part = |s: &String| match bare {
        true => s.chars().filter(|c| !c.is_whitespace()).collect(),
        false => words(s),
    };
    let all: String = printed.iter().map(part).collect();
    let mut rows = rows.iter().map(part).filter(|r| !r.is_empty()).peekable();
    rows.peek().is_some() && rows.all(|r| all.contains(&r))
}

/// The letters and digits. Marks and frames come and go, and programs jump over spaces.
fn words(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphabetic()).collect()
}

/// Everything that can be seen but marks and frames.
fn ink(s: &str) -> String {
    s.chars()
        .filter(|c| !(c.is_whitespace() || is_frame(*c) || MARKS.contains(c)))
        .collect()
}

/// The rest of a row from the first letter or digit behind `n` bytes of them.
fn behind(row: &str, n: usize) -> &str {
    let mut before = 0;
    for (i, c) in row.char_indices().filter(|(_, c)| c.is_alphanumeric()) {
        if before >= n {
            return &row[i..];
        }
        before += c.len_utf8();
    }
    ""
}

/// Where in a row `n` bytes of its [`ink`] have passed.
fn after(row: &str, n: usize) -> usize {
    let mut before = 0;
    for (i, c) in row.char_indices() {
        if before >= n {
            return i;
        }
        if !ink(c.encode_utf8(&mut [0; 4])).is_empty() {
            before += c.len_utf8();
        }
    }
    row.len()
}

/// A row without the mark in front of it and the side of a box, unless there is nothing else.
fn unmarked(row: &str) -> &str {
    let row = row.trim_start();
    let text =
        row.trim_start_matches(|c: char| c.is_whitespace() || is_frame(c) || MARKS.contains(&c));
    if text.is_empty() { row } else { text }
}

/// The mark in front of a row.
fn mark_of(row: &str) -> Option<char> {
    let mut row = row
        .chars()
        .skip_while(|c| c.is_whitespace() || is_frame(*c));
    row.next().filter(|c| MARKS.contains(c))
}

/// The row of a choice as it is while another one is marked.
fn mark_off(row: &str) -> String {
    let rest = row.trim_start_matches(|c: char| c.is_whitespace() || is_frame(c));
    let text = rest.trim_start_matches(MARKS);
    let before = &row[..row.len() - rest.len()];
    let marks = rest.chars().count() - text.chars().count();
    format!("{before}{}{text}", " ".repeat(marks))
}

/// The words that `bytes` print, in pieces: between two of them is a control character or an escape
/// sequence.
fn pieces(bytes: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = texts(bytes).iter().map(|r| words(r)).collect();
    out.retain(|p| !p.is_empty());
    out
}

/// The text that `bytes` print, as it is between control characters and escape sequences.
fn texts(bytes: &[u8]) -> Vec<String> {
    read(bytes).runs.into_iter().map(|r| r.text).collect()
}

/// The same, and where it is put.
fn read(bytes: &[u8]) -> Since {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Since {
        all: true,
        ..Since::default()
    };
    let (mut run, mut top) = (String::new(), false);
    // Letters of the line drawing set (`ESC ( 0`) are lines.
    let mut drawing = false;
    let mut chars = text.chars().chain(['\0']);
    while let Some(c) = chars.next() {
        if !c.is_control() {
            if !(drawing && ('_'..='~').contains(&c)) {
                run.push(c);
            }
            continue;
        }
        if !run.is_empty() {
            let text = std::mem::take(&mut run);
            out.runs.push(Run::new(text, std::mem::take(&mut top)));
        }
        out.feeds |= matches!(c, '\n' | '\x0b' | '\x0c');
        if c != '\x1b' {
            continue;
        }
        match chars.next() {
            Some('[') => {
                let mut args = String::new();
                let end = chars.find(|c| {
                    let end = ('@'..='~').contains(c);
                    args.extend((!end).then_some(*c));
                    end
                });
                let first = matches!(args.split(';').next(), Some("" | "0" | "1"));
                match end {
                    Some('H' | 'f' | 'd') => (top, out.up) = (top || first, true),
                    Some('A' | 'F' | 'u') => out.up = true,
                    // Another screen.
                    Some('h' | 'l') => out.up |= args.contains("47") || args.contains("1049"),
                    Some('r') if !args.starts_with('?') => {
                        (out.up, out.region) = (true, out.region || !first);
                    }
                    _ => {}
                }
            }
            // A title, a colour, a link: up to BEL or ESC \.
            Some(']' | 'P' | '_' | '^' | 'X') => {
                if chars.find(|c| matches!(c, '\x07' | '\x1b')) == Some('\x1b') {
                    chars.next();
                }
            }
            Some('(') => drawing = chars.next() == Some('0'),
            Some(' '..='/') => {
                chars.next();
            }
            Some('c') => (top, out.up) = (true, true),
            Some('M' | '8') => out.up = true,
            _ => {}
        }
    }
    out
}

/// What a program printed: the newer part, and up to as much before it.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct Printed {
    new: Vec<u8>,
    before: Vec<u8>,
    /// There was even more.
    more: bool,
}

impl Printed {
    fn add(&mut self, bytes: &[u8]) {
        let tail = &bytes[bytes.len().saturating_sub(KEPT)..];
        self.more |= tail.len() < bytes.len();
        if self.new.len() + tail.len() > KEPT && !self.new.is_empty() {
            // One copy of each byte, also in a flood.
            std::mem::swap(&mut self.new, &mut self.before);
            self.more |= !self.new.is_empty();
            self.new.clear();
        }
        self.new.extend_from_slice(tail);
    }

    fn clear(&mut self) {
        self.new.clear();
        self.before.clear();
        self.more = false;
    }

    fn kept(&self) -> Vec<u8> {
        [&self.before[..], &self.new].concat()
    }

    fn all(&self) -> Since {
        self.since(self.before.len() + self.new.len() + usize::from(self.more))
    }

    /// The last `n` bytes.
    fn since(&self, n: usize) -> Since {
        let mut kept = self.kept();
        let all = n <= kept.len();
        let mut bytes = kept.split_off(kept.len().saturating_sub(n));
        let clear = bytes.windows(CLEAR.len()).rposition(|w| w == CLEAR);
        if let Some(i) = clear {
            bytes.drain(..i);
        } else if !all {
            // Not from the middle of a sequence.
            let from = bytes.iter().position(u8::is_ascii_control);
            bytes.drain(..from.unwrap_or(bytes.len()));
        }
        let mut out = read(&bytes);
        let mut top = false;
        out.runs.retain_mut(|run| {
            run.top |= std::mem::take(&mut top);
            let kept = !(run.ink.is_empty() || super::ticks(&run.text));
            top = run.top && !kept;
            kept
        });
        out.cleared = clear.is_some();
        out.all = all || out.cleared;
        out
    }
}

/// What a program printed since the last look, or since the last key if that came later. From where it has
/// cleared the screen the last time: nothing older is left.
#[derive(Debug, Default)]
struct Since {
    runs: Vec<Run>,
    cleared: bool,
    /// Nothing is missing.
    all: bool,
    /// The cursor went down, and up again or to some other place.
    feeds: bool,
    up: bool,
    /// Only the rows below the first one go up when the cursor goes down behind the last one (`ESC [ 2 ; 24 r`).
    region: bool,
}

impl Since {
    /// What the program has drawn the last time, up to this run. It can have drawn the same several times, with other
    /// rows below the question or without.
    fn last_drawing(&self, end: usize) -> &[Run] {
        let from = self.runs.len() - period(&self.runs);
        let from = match (1..end).contains(&from) {
            true => from,
            false => end - period(&self.runs[..end]),
        };
        let drawn = &self.runs[from..end];
        // A program that puts each row in its place goes to the first one before.
        let top = drawn.iter().rposition(|r| r.top).filter(|_| !self.feeds);
        &drawn[top.unwrap_or(0)..]
    }
}

/// A text that a program printed without a control character or an escape sequence in it.
#[derive(Debug)]
struct Run {
    text: String,
    ink: String,
    /// The cursor went to the first row before it.
    top: bool,
}

impl Run {
    fn new(text: String, top: bool) -> Run {
        let ink = ink(&text);
        Run { text, ink, top }
    }

    /// Whether this row can have it or what is left of it. `ink` is that of the row.
    fn touches(&self, row: &str, ink: &str) -> bool {
        let mut words = self.text.split(|c: char| !c.is_alphanumeric());
        ink.contains(&self.ink)
            || self.ink.contains(ink)
            || words.any(|w| w.contains(char::is_alphabetic) && row.contains(w))
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Question {
    /// As the last look read it, with the id that the first one gave it.
    ask: Ask,
    text: Text,
    /// What was marked when it was new.
    mark: String,
    /// What the program printed since the last look.
    printed: Printed,
}

impl Question {
    fn new(mut ask: Ask, text: Text) -> Question {
        if text.drawing.is_some() {
            // Others can have the same rows.
            ask.wording = text.wording();
            ask.cut.get_or_insert(Cut::Above);
        }
        Question {
            ask,
            mark: text.mark.clone(),
            text,
            printed: Printed::default(),
        }
    }

    /// Where `now` shows this question, if nobody has typed since the last look. The program has printed
    /// `new` bytes since.
    fn stands_in(&self, now: &Text, new: usize) -> Option<Place> {
        let since = self.printed.since(new);
        // Without a line feed none of it goes off the screen.
        let seen = self.text.part.as_ref().filter(|_| !since.feeds);
        if seen.is_some_and(|s| !ink(&now.rows.concat()).ends_with(s)) {
            return None;
        }
        // Nobody can compare the rows that a program leaves out. So it is the same only if nothing else was there.
        let low = !since.feeds && (seen.is_some() || self.text.has_no_room(now));
        let less = low && now.piece(&since).is_some() || self.text.left_out(now, &since);
        if less && self.is_between(now, new) {
            return None;
        }
        self.text.stands_in(now, &since)
    }

    /// The same, and nothing in `now` is left out of it.
    fn stands_whole_in(&self, now: &Text, new: usize) -> bool {
        self.stands_in(now, new).is_some() && !self.text.left_out(now, &self.printed.since(new))
    }

    /// Whether the last `new` bytes say that something else was on the screen, or nobody can know.
    fn is_between(&self, now: &Text, new: usize) -> bool {
        let kept = self.printed.kept();
        let printed = kept.len().checked_sub(new).map(|from| &kept[from..]);
        printed.is_none_or(|p| self.text.is_between(now, p))
    }

    /// It stands there now, as `ask` and `text` say. The program has printed `new` bytes since the last look.
    fn looks(&mut self, ask: Ask, text: Text, place: Place, new: usize) {
        let since = self.printed.since(new);
        self.printed.clear();
        self.moves_to(ask, text, place, &since);
    }

    /// The one that is there now, if this one is not. The last `new` bytes were printed since the last look; `count` as for
    /// [`Text::is_new`].
    fn next(mut self, ask: Ask, mut now: Text, new: usize, count: u64) -> Question {
        let since = self.printed.since(new);
        if self.text.only_end(&now, &since, letters) {
            // Only the rest can say which one it is.
            self.text.is_short(&now, &since);
            return self;
        }
        now.is_new(&since, count);
        // The program has drawn all of it, after a clear or for another size.
        let all = since.cleared || self.text.other_size(&now);
        let all = all && now.drawing.is_none();
        if let Some(p) = now.piece(&since).filter(|_| all) {
            now.begins_at(p.place);
        }
        Question::new(ask, now)
    }

    fn moves_to(&mut self, ask: Ask, text: Text, place: Place, since: &Since) {
        let less = ask.choices.len() < self.ask.choices.len();
        let place = Place {
            cut: place.cut || less,
            ..place
        };
        if self.text.moves_to(text, place, since) {
            let old = std::mem::replace(&mut self.ask, ask);
            (self.ask.id, self.ask.wording) = (old.id, old.wording);
        }
    }
}

/// A question that has its answer.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Used {
    /// As the last look read it. `printed`: since the last key.
    q: Question,
    /// The letters that were on the screen when it got its answer.
    known: String,
    /// The keys since then, as they came: nothing is made of them until somebody looks.
    typed: Vec<u8>,
    /// When the last of them came.
    #[serde(with = "lb_common::mono")]
    last: Instant,
    /// It was drawn once more since the last key, and the same choice is marked as when it was new.
    again: bool,
    /// The screen has settled without it in the meantime.
    away: bool,
}

/// What the screen shows of a question that has its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Left {
    /// The program has not got to the answer yet, or did not want it.
    There,
    /// It was drawn once more. The program can have done that before it got to the answer, or it asks the same again.
    Again,
    /// The same words, drawn once more with other symbols, or with something new in between. That can be what the
    /// program says to the answer, before it takes the question away, or it asks again below what it has done.
    Nearly,
    /// Whatever is asked now is asked anew.
    Gone,
}

impl Used {
    /// `last`: when the last key came.
    fn new(q: Question, last: Instant) -> Used {
        Used {
            known: letters(&q.text.screen.concat()),
            q,
            typed: Vec::new(),
            last,
            again: false,
            away: false,
        }
    }

    fn on_type(&mut self, now: Instant, keys: &[u8]) {
        self.last = now;
        self.typed.extend_from_slice(&keys[..keys.len().min(TYPED)]);
        self.typed.drain(..self.typed.len().saturating_sub(TYPED));
        self.q.printed.clear();
        self.again = false;
    }

    /// What `ask` and `now` show of it. The program has printed `new` bytes since the last look, or since the
    /// last key if that came later.
    fn remains(&mut self, ask: &Ask, now: &Text, new: usize) -> Left {
        let since = self.q.printed.since(new);
        let printed = self.printed();
        let drawn = now.mark == self.q.mark && shows(&printed, last(&now.rows, now.own));
        // Where nothing was printed nothing else can stand there, whatever another size has made of its rows and
        // of the mark.
        let same = new == 0 && self.again;
        let known = || now.drawing(&since).and_then(|d| self.q.text.knows(&d, now));
        if !same
            && (self.q.text.is_above(now, &self.q.printed.all())
                || known().is_none()
                    && self.q.text.replaced(now, &since) == Some(Rewrapped::Differs)
                || drawn && self.is_between(&printed, now))
        {
            self.again = false;
            return Left::Gone;
        }
        if let Some(place) = self.q.text.stands_in(now, &since) {
            self.q.moves_to(ask.clone(), now.clone(), place, &since);
            // Another mark shows what was chosen.
            self.again = same || now.mark == self.q.mark && (self.again || drawn);
        } else if !same {
            self.again = false;
            return if drawn && self.q.text.still(now, "") {
                Left::Nearly
            } else if self.q.text.still(now, &self.echo()) {
                Left::There
            } else if self.q.text.is_parted(now) {
                Left::Nearly
            } else {
                Left::Gone
            };
        }
        if self.again { Left::Again } else { Left::There }
    }

    /// What stands there now is nearly the same, and would be what is asked again. `new` and `count` are those of
    /// [`Used::remains`] and [`Text::is_new`].
    fn becomes(&mut self, ask: Ask, mut text: Text, new: usize, count: u64) {
        let since = self.q.printed.since(new);
        if self.q.text.only_end(&text, &since, letters) {
            self.q.text.is_short(&text, &since);
            self.again = true;
            return;
        }
        let printed = std::mem::take(&mut self.q.printed);
        text.is_new(&since, count);
        self.q = Question {
            printed,
            ..Question::new(ask, text)
        };
        self.again = true;
    }

    /// The words that were typed.
    fn echo(&self) -> String {
        pieces(&self.typed).concat()
    }

    /// The text that was printed since the last key, as [`texts`] has it.
    fn printed(&self) -> Vec<String> {
        let printed = self.q.printed.kept();
        // Not from the middle of a sequence.
        let from = printed.iter().position(u8::is_ascii_control);
        let from = from.filter(|_| self.q.printed.more).unwrap_or(0);
        texts(&printed[from..])
    }

    /// Whether something else was on the screen since the last key and is not there any more, going by what was
    /// `printed`. If the question was drawn once more as well, it is asked anew without a doubt: many programs
    /// draw it again when a key comes, for another choice is marked then, but nothing else.
    fn is_between(&self, printed: &[String], now: &Text) -> bool {
        // What the screen has no room for can be the first rows of the question, and those nobody has seen if there
        // never was any for them. So what belongs to the last drawing was not in between.
        let drawing = self.q.printed.all();
        let piece = now.piece(&drawing).filter(|p| now.loses(&drawing, p));
        let above = piece.map_or(&[][..], |p| drawing.last_drawing(p.end));
        let above: Vec<String> = above.iter().map(|r| letters(&r.text)).collect();
        // What was said before was not either. Another size can cut its rows off in other places.
        let past = self.q.text.past.iter().map(|(_, r)| r);
        let past = past.chain(&self.q.text.screen).map(|r| letters(r));
        let past: Vec<String> = past.filter(|r| r.len() >= WORD).collect();
        let cut = |p: &String| {
            let mut rows = above.iter().filter(|r| r.len() >= WORD).chain(&past);
            rows.any(|r| r.starts_with(p.as_str()) || p.starts_with(r.as_str()))
        };
        let screens = [&self.q.text, now].map(|t| letters(&t.screen.concat()));
        let known = [
            &self.known,
            &screens[0],
            &screens[1],
            &letters(&self.echo()),
        ];
        let new = |p: &String| !(known.iter().any(|k| k.contains(p)) || cut(p));
        let mut printed = printed.iter().map(|p| letters(p));
        printed.any(|p| p.len() >= WORD && new(&p))
    }
}

/// What a look found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// Nothing that anybody has to be told.
    Same,
    /// The same question can be answered (again).
    Ready,
    /// The first question since the pane waits.
    First,
    /// Another one took the place of the last.
    Next,
}

/// The question of a pane (part of `Attn`, under the pane lock).
///
/// Serde: another server goes on with the pane (`handover`). What it cannot read, it looks for again.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Standing {
    /// The one that can be answered.
    now: Option<Question>,
    /// The one that was answered last, as long as nothing else is asked.
    used: Option<Used>,
    /// When the screen may have changed last; `None` once it was looked at.
    #[serde(with = "lb_common::mono::opt")]
    stirred: Option<Instant>,
    /// So many bytes came out of the program since then, or since the last key if that is later.
    printed: usize,
    /// The screen got another size since some of that was printed.
    older: bool,
    /// Keys came that only move the mark.
    steered: bool,
    /// So many bytes the echo of everything can have that was typed since the last look.
    echo: usize,
    /// The last key that came when the screen had changed since the last look. Nobody knows what for.
    #[serde(with = "lb_common::mono::opt")]
    blind: Option<Instant>,
    /// The last look could not tell whether the same is asked again: one more is due then, also when nothing is
    /// printed until then.
    #[serde(with = "lb_common::mono::opt")]
    later: Option<Instant>,
    /// Somebody was told that there is nothing to answer, because the screen was being drawn.
    missed: bool,
    /// Ids given out so far.
    ids: u64,
    /// How often one question took the place of another.
    followed: u64,
}

impl Default for Standing {
    fn default() -> Standing {
        Standing {
            now: None,
            used: None,
            stirred: None,
            printed: 0,
            older: false,
            steered: false,
            echo: 0,
            blind: None,
            later: None,
            missed: false,
            // Not from 0: an id from before a restart of the server must not come back.
            ids: lb_term::unix_ms(),
            followed: 0,
        }
    }
}

impl Standing {
    /// Grows whenever the next question follows while the pane goes on waiting.
    pub fn followed(&self) -> u64 {
        self.followed
    }

    /// There is a question that nobody has answered yet.
    pub fn stands(&self) -> bool {
        self.now.is_some()
    }

    /// Its id.
    pub fn id(&self) -> Option<&str> {
        self.now.as_ref().map(|q| q.ask.id.as_str())
    }

    /// The question on the screen has its answer, and the program has shown nothing new since.
    pub fn answered(&self) -> bool {
        self.now.is_none() && self.used.as_ref().is_some_and(|u| !u.away)
    }

    /// The pane is too low for the question that stands there, and the program has left out some of it.
    pub fn low(&self) -> bool {
        self.now.as_ref().is_some_and(|q| q.text.short)
    }

    /// Whether the program has printed this line of the question once more since it got a key. If nothing stands
    /// behind it then, the program has taken that key and asks again.
    pub fn drawn_again(&self, line: &str) -> bool {
        let used = self.used.as_ref();
        used.is_some_and(|u| shows(&u.printed(), &[line.to_string()]))
    }

    /// Hot path: called for every chunk of output.
    #[inline]
    pub fn on_output(&mut self, now: Instant, bytes: &[u8]) {
        self.stirred = Some(now);
        self.printed = self.printed.saturating_add(bytes.len());
        if let Some(q) = &mut self.now {
            q.printed.add(bytes);
        } else if let Some(u) = &mut self.used {
            if u.away && now >= u.last + REACTS {
                // Whatever is asked from now on is asked anew.
                self.used = None;
            } else {
                u.q.printed.add(bytes);
            }
        }
    }

    /// The question on this screen, on which the last output still is.
    fn examine(&self, screen: &Screen) -> (Ask, Text) {
        let (ask, mut text) = examine(screen);
        let above = text.of.first().map_or(0, |i| *i);
        let rows = screen.at.iter().copied().zip(screen.rows.iter().cloned());
        text.past = screen
            .past
            .iter()
            .cloned()
            .chain(rows.take(above))
            .collect();
        (text.off, text.more, text.aside) = (screen.past.len(), screen.more, screen.aside);
        text.goes_on = above == 0 && screen.goes_on;
        text.older = self.older;
        (ask, text)
    }

    /// The screen gets another size. `screen` is the last one, on which what was printed until now still is
    /// as it was printed: later its rows are broken in other places, or cut off, and older ones stand above
    /// them. So if the question only was drawn again, that is known from here on.
    pub fn on_resize(&mut self, now: Instant, screen: impl FnOnce() -> Screen) {
        self.stirred = Some(now);
        let new = self.printed;
        if new > 0 && (self.now.is_some() || self.used.is_some()) {
            let (ask, text) = self.examine(&screen());
            let stands = if let Some(q) = &mut self.now {
                let place = q.stands_in(&text, new);
                if let Some(place) = place {
                    q.looks(ask, text, place, new);
                }
                place.is_some()
            } else if let Some(u) = &mut self.used {
                let left = u.remains(&ask, &text, new);
                if left == Left::Nearly {
                    self.ids += 1;
                    u.becomes(ask, text, new, self.ids);
                }
                left != Left::Gone
            } else {
                false
            };
            self.older = !stands;
            if stands {
                self.printed = 0;
            }
        }
        let standing = self.now.as_mut().map(|q| &mut q.text);
        let used = self.used.as_mut().map(|u| &mut u.q.text);
        if let Some(text) = standing.or(used) {
            (text.resized, text.ends) = (true, None);
            text.part = text.part.as_ref().map(|_| String::new());
        }
    }

    /// The pane waits, and what its screen shows may be old already.
    pub fn on_need(&mut self, now: Instant) {
        self.stirred.get_or_insert(now);
        // Nobody has looked for a question there yet, so to whoever types now it is as good as new.
        if self.now.is_none() && self.blind.is_none() {
            self.printed = self.printed.max(1);
        }
    }

    /// Keys that can only have moved the mark in a menu.
    pub fn on_steer(&mut self, now: Instant) {
        self.stirred = Some(now);
        self.steered = true;
    }

    /// An answer, or any other `keys`: whatever is asked on the screen now is used up. `seen`: it is
    /// certain that what stands here is still there ([`Standing::offered`] said so just now). Returns
    /// whether there was a question until now.
    ///
    /// This comes before the program gets the keys. What it prints because of them is newer for certain
    /// then, and no tap can come in between. The other way round its next question could be here first,
    /// and would be used up by keys that were for the last one. But every key waits for this, so the
    /// screen is not read: that takes longer than all the rest of its way. What was on it matters only if
    /// the next look finds a question there, and that look decides whether the keys were for it.
    pub fn on_type(&mut self, now: Instant, keys: &[u8], seen: bool) -> bool {
        if seen {
            self.blind = None;
        } else if self.printed > 0 || self.blind.is_some() || self.later.is_some() {
            self.blind = Some(now);
        }
        self.echo = self.echo.saturating_add(echo_of(keys));
        let there = self.now.is_some();
        if let Some(q) = self.now.take() {
            self.used = Some(Used::new(q, now));
        }
        if let Some(u) = &mut self.used {
            u.on_type(now, keys);
        }
        self.stirred = Some(now);
        self.printed = 0;
        self.steered = false;
        there
    }

    /// The program said itself that it does not wait, or another one runs now.
    pub fn clear(&mut self) {
        self.now = None;
        self.used = None;
        self.echo = 0;
        self.blind = None;
        self.later = None;
    }

    /// The screen has settled, and the pane waits for no answer. But where a question has got its answer just now, the
    /// program may have drawn only the first rows of it again so far.
    pub fn away(&mut self) {
        let used = self.used.take();
        self.gone();
        self.used = used.map(|u| Used {
            again: false,
            away: true,
            ..u
        });
    }

    /// The program has ended, or another one takes its place.
    pub fn gone(&mut self) {
        self.clear();
        self.stirred = None;
        self.printed = 0;
        self.steered = false;
        self.missed = false;
    }

    /// When the screen will have settled, if nothing more happens, or when one more look is due; `None` if it was
    /// looked at since. After a key that was perhaps for something nobody had seen, the program gets the time to
    /// show what it did.
    pub fn due(&self, settle: Duration) -> Option<Instant> {
        let settled = self.stirred.map(|t| t + settle).or(self.later)?;
        let shown = self.blind.filter(|_| self.printed > 0);
        Some(shown.map_or(settled, |key| settled.max(key + REACTS)))
    }

    /// Like [`Standing::due`], for a program that may be drawing something else right now.
    pub fn drawing(&self, settle: Duration) -> Option<Instant> {
        self.due(settle).filter(|_| self.printed > 0)
    }

    /// The question that can be answered now. While the screen is not settled, that is the last one as
    /// long as it is there unchanged: a clock beside it does not take it away. Not one of which the program has left out
    /// some: the next one can differ only there, and nothing would say so.
    pub fn offered(&mut self, screen: impl FnOnce() -> Screen) -> Option<&Ask> {
        let q = self.now.as_ref().filter(|q| !q.text.short)?;
        let new = self.printed;
        if self.steered || new > 0 && !q.stands_whole_in(&self.examine(&screen()).1, new) {
            self.missed = true;
            return None;
        }
        Some(&q.ask)
    }

    /// Read the settled screen of a pane that waits.
    pub(crate) fn look(&mut self, now: Instant, screen: &Screen) -> Look {
        self.stirred = None;
        let printed = std::mem::take(&mut self.printed);
        let steered = std::mem::take(&mut self.steered);
        let echo = std::mem::take(&mut self.echo);
        let blind = self.blind.take();
        self.later = None;
        let missed = std::mem::take(&mut self.missed);
        let (ask, text) = self.examine(screen);
        self.older = false;
        let (mut moved, mut again) = (None, None);
        if let Some(q) = &mut self.now {
            let place = q.stands_in(&text, printed);
            // Where nothing was printed, nothing else can be asked: another size broke its rows so
            // that they cannot be read any more.
            if place.is_some() || printed == 0 {
                let low = q.text.short;
                if let Some(place) = place {
                    q.looks(ask, text, place, printed);
                }
                let now_low = q.text.short;
                return if low != now_low || !now_low && (steered || missed) {
                    Look::Ready
                } else {
                    Look::Same
                };
            }
            let since = q.printed.since(printed);
            let another = q.text.is_above(&text, &since) || q.text.hides_another(&text, &since);
            let end = !another && q.text.only_end(&text, &since, letters);
            if end && !q.is_between(&text, printed) {
                // There is no room for the rest, so it is compared when there is. What was offered until now is not any more.
                if !(q.text.only_end(&text, &since, ink) && q.text.is_marked_like(&text)) {
                    self.ids += 1;
                    q.ask.id = q.text.id(self.ids);
                }
                let low = q.text.short;
                q.text.is_short(&text, &since);
                q.printed.clear();
                return if low { Look::Same } else { Look::Ready };
            }
            // Another choice is marked, which Enter would take, or a number in it has changed. Or nobody knows
            // whether what the screen has no room for is the same.
            let same = || match steered {
                true => q.text.still(&text, ""),
                false => q.text.reads_like(&text),
            };
            if !another && same() {
                moved = Some(std::mem::take(&mut q.mark));
            }
        } else {
            let used = self.used.as_mut();
            let used = used.map(|u| (u.remains(&ask, &text, printed), u.away, u.last));
            match (used, blind) {
                (Some((Left::There, false, _)), _) => return Look::Same,
                // Where nothing was printed, only a key can have been for something that nobody had seen.
                (Some((Left::Nearly | Left::Gone, false, _)), None) if printed == 0 => {
                    return Look::Same;
                }
                // Perhaps it is asked again, and perhaps the program has not got to the answer yet. One more look when
                // it has had the time to go on, whether it prints something until then or not: a question
                // comes later for that, but it is not lost.
                (Some((Left::There | Left::Again | Left::Nearly, _, key)), _)
                    if now < key + REACTS =>
                {
                    self.later = Some(key + REACTS);
                    self.printed = printed;
                    return Look::Same;
                }
                // What is known of it holds for the next one: this size may not show all of it.
                (Some((Left::There | Left::Again, ..)), _) => again = self.used.take(),
                (_, Some(key)) if only_echo(printed, echo, &text) => {
                    // Somebody was faster than the first look at it.
                    self.used = Some(Used::new(Question::new(ask, text), key));
                    return Look::Same;
                }
                _ => {}
            }
        }
        let follows = match (&again, &self.used) {
            (Some(u), _) | (None, Some(u)) => !u.away,
            (None, None) => self.now.is_some(),
        };
        self.ids += 1;
        let last = self.now.take().or(self.used.take().map(|u| u.q));
        let mut next = match (again, last) {
            (Some(u), _) => u.q,
            (None, Some(q)) => q.next(ask, text, printed, self.ids),
            (None, None) => Question::new(ask, text),
        };
        next.ask.id = next.text.id(self.ids);
        next.printed.clear();
        let known = moved.is_some();
        if let Some(mark) = moved {
            next.mark = mark;
        }
        self.now = Some(next);
        if known {
            return Look::Ready;
        }
        if follows {
            self.followed += 1;
            return Look::Next;
        }
        Look::First
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_term::Terminal;

    const SETTLE: Duration = Duration::from_millis(350);

    /// The program clears the screen and asks for leave to run a command.
    fn menu(command: &str, marked: u32) -> String {
        let mark = |n| if n == marked { "❯" } else { " " };
        format!(
            "\x1b[H\x1b[2JBash command\r\n\r\n  {command}\r\n\r\nDo you want to proceed?\r\n{} 1. Yes\r\n{} 2. No\r\n",
            mark(1),
            mark(2)
        )
    }

    /// The same in a box, with something said above it.
    fn boxed(said: &str) -> String {
        let rows = [
            "Bash command",
            "",
            "  make",
            "",
            "Do you want to proceed?",
            "❯ 1. Yes",
            "  2. No",
        ];
        let rows = rows.map(|r| format!("│ {r:<30} │\r\n")).concat();
        let line = "─".repeat(32);
        format!("\x1b[H\x1b[2J{said}\r\n╭{line}╮\r\n{rows}╰{line}╯\r\n")
    }

    struct Pane {
        term: Terminal,
        q: Standing,
        now: Instant,
    }

    impl Pane {
        fn new(cols: u16, rows: u16) -> Pane {
            Pane {
                term: Terminal::new(cols, rows, 1000),
                q: Standing::default(),
                now: Instant::now(),
            }
        }

        fn asking(text: &str) -> Pane {
            let mut p = Pane::new(60, 12);
            p.prints(text);
            assert_eq!(p.settles(), Look::First, "{text:?}");
            p
        }

        fn prints(&mut self, s: &str) {
            self.term.feed(s.as_bytes());
            self.q.on_output(self.now, s.as_bytes());
        }

        /// Nothing more happens until somebody looks.
        fn settles(&mut self) -> Look {
            self.now = self.q.due(SETTLE).unwrap_or(self.now + SETTLE);
            self.q.look(self.now, &Screen::of(&self.term, None))
        }

        fn types(&mut self, keys: &str) -> bool {
            self.q.on_type(self.now, keys.as_bytes(), false)
        }

        fn resizes(&mut self, cols: u16, rows: u16) {
            self.q.on_resize(self.now, || Screen::of(&self.term, None));
            self.term.resize(cols, rows);
        }

        fn offered(&mut self) -> Option<Ask> {
            let term = &self.term;
            self.q.offered(|| Screen::of(term, None)).cloned()
        }

        fn id(&mut self) -> Option<String> {
            self.offered().map(|a| a.id)
        }
    }

    #[test]
    fn nothing_is_offered_while_it_is_drawn() {
        let mut p = Pane::new(60, 12);
        p.prints("Bash command\r\n\r\n  make\r\n\r\n");
        assert_eq!(p.offered(), None);
        p.prints("Do you want to proceed?\r\n❯ 1. Yes\r\n");
        assert_eq!(p.offered(), None);
        p.prints("  2. No\r\n");
        assert_eq!(p.offered(), None, "complete, but who knows that");
        assert_eq!(p.settles(), Look::First);
        let a = p.offered().unwrap();
        assert_eq!((a.choices.len(), a.lines[2].trim()), (2, "make"));
        assert!(a.id != a.wording && a.wording.len() == 24);
        // Drawn again, one part after the other. Nobody can answer the parts.
        p.prints("\x1b[H\x1b[2JBash command\r\n\r\n  make\r\n\r\n");
        assert_eq!(p.offered(), None);
        p.prints("Do you want to proceed?\r\n❯ 1. Yes\r\n  2. No\r\n");
        assert_eq!(p.id(), Some(a.id.clone()));
        // Who was told that there is nothing hears that it is back.
        assert_eq!(p.settles(), Look::Ready);
        assert_eq!(p.id(), Some(a.id));
    }

    #[test]
    fn an_empty_screen_shows_no_question() {
        for clear in ["\x1b[H\x1b[2J", "\x1b[H\x1b[J", "\x1bc", "\x1b[2J"] {
            for size in [(60, 12), (60, 5), (20, 12), (100, 40)] {
                // It stands, and the pane goes on waiting, for instance because of a bell.
                let mut p = Pane::asking(&menu("make", 1));
                let id = p.id();
                p.resizes(size.0, size.1);
                assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
                p.prints(clear);
                assert_eq!(p.offered(), None, "{clear:?} {size:?}");
                p.settles();
                assert_ne!(p.id(), id, "{clear:?} {size:?}");
                // It has its answer. Of the next one, which ends in the same way, no more could be seen before.
                let mut p = Pane::new(60, 3);
                p.prints(&menu("make", 1));
                assert_eq!(p.settles(), Look::First);
                assert!(p.types("1"));
                p.prints(clear);
                p.resizes(size.0, size.1);
                p.settles();
                p.prints(&menu("make install", 1));
                if p.settles() == Look::Same {
                    // This pane is too low as well, and the first one can have been the same.
                    assert_eq!((p.id(), size.1), (None, 5), "{clear:?} {size:?}");
                    p.settles();
                }
                assert_ne!(p.id(), None, "{clear:?} {size:?}");
                // The pane waits with nothing on its screen, and perhaps somebody types. What comes then is new,
                // whether there was something above or not.
                for (typed, above) in ["", "1", "y\r"].iter().flat_map(|t| [(*t, 0), (*t, 30)]) {
                    let what = format!("{clear:?} {size:?} {typed:?} {above}");
                    let mut p = Pane::new(60, 12);
                    p.prints(&format!("{}{clear}", "I will build it.\r\n".repeat(above)));
                    p.settles();
                    let empty = p.id();
                    if !typed.is_empty() {
                        p.types(typed);
                        assert_eq!((p.settles(), p.id()), (Look::Same, None), "{what}");
                    }
                    p.resizes(size.0, size.1);
                    p.prints(&menu("make", 1));
                    assert_eq!((p.id(), p.settles()), (None, Look::Next), "{what}");
                    assert!(p.id().is_some() && p.id() != empty, "{what}");
                }
            }
        }
    }

    #[test]
    fn where_the_screen_shows_its_begin_nothing_above_it_counts() {
        let mut p = Pane::asking(&boxed("⏺ I will build it."));
        let id = p.id();
        p.prints(&boxed("⏺ I will build it and then I will run the tests."));
        assert_eq!((p.settles(), p.id()), (Look::Same, id));
        // The same after an answer: that a line above it is new does not say that it is asked again. That all of
        // it was drawn once more can mean that.
        assert!(p.types("1"));
        let key = p.now;
        p.prints("\x1b[H\x1b[2K⏺ I will build it, then I will run the tests.\x1b[12;1H");
        assert_eq!((p.settles(), p.id()), (Look::Same, None));
        assert_eq!(p.q.due(SETTLE), None);
        p.prints(&boxed("⏺ I will build it, and then the tests come."));
        assert_eq!((p.settles(), p.id()), (Look::Same, None));
        assert_eq!((p.settles(), p.now), (Look::Next, key + REACTS));
    }

    #[test]
    fn a_line_above_it_does_not_bring_an_answered_one_back() {
        let ask = |command| {
            let text = menu(command, 1);
            text.strip_prefix("\x1b[H\x1b[2J").unwrap().to_string()
        };
        let text = ask("make step1 and then put everything in its place");
        let up = |rows: usize| format!("\r\x1b[{rows}A\x1b[J");
        for known in [false, true] {
            let mut p = Pane::new(60, 24);
            p.prints(&format!("I will build it.\r\n\r\n{text}"));
            assert_eq!(p.settles(), Look::First);
            if known {
                // Its 7 rows are 8 on a narrow screen. The program goes up by 7, and the first one stays.
                p.resizes(40, 24);
                p.prints(&format!("{}{text}", up(7)));
                assert_eq!(p.settles(), Look::Same);
            }
            let q = &p.q.now.as_ref().unwrap().text;
            assert_eq!((q.sure > 0, q.first() > 0), (known, known));
            assert!(p.types("1"));
            let (key, up) = (p.now, up(if known { 8 } else { 7 }));
            // The program says what it does, and has not taken the question away yet.
            p.prints(&format!("{up}⏺ Running it.\r\n{text}"));
            assert_eq!((p.settles(), p.id()), (Look::Same, None), "{known}");
            p.prints(&format!("{up}⏺ Still running it.\r\n{text}"));
            assert_eq!(p.id(), None);
            assert_eq!((p.settles(), p.id()), (Look::Same, None));
            if known {
                // A new row in it makes it another one, without a doubt.
                let more = text.replace("Bash command\r\n", "Bash command\r\n  cd build\r\n");
                p.prints(&format!("{up}{more}"));
                assert_eq!((p.settles(), p.now), (Look::Next, key + 3 * SETTLE));
            } else {
                // It can be asked again below what was done. The program has 2 s to go on.
                assert_eq!((p.settles(), p.now), (Look::Next, key + REACTS));
            }
            assert!(p.id().is_some() && p.types("1"));
            // Another one does not wait for that.
            p.prints(&format!("{up}{}", ask("make install")));
            assert_eq!(p.settles(), Look::Next, "{known}");
            assert!(p.id().is_some() && p.now < key + 2 * REACTS, "{known}");
            // Not even while nobody knows whether the last one is asked again.
            assert!(p.types("1"));
            let key = p.now;
            p.prints(&format!("{up}{}", ask("make install")));
            assert_eq!((p.settles(), p.id()), (Look::Same, None), "{known}");
            p.prints(&format!("{up}{}", ask("make clean")));
            assert_eq!(
                (p.settles(), p.now),
                (Look::Next, key + 2 * SETTLE),
                "{known}"
            );
        }
    }

    #[test]
    fn what_is_drawn_can_be_only_a_part_of_it() {
        // One row less, and only what stands in another place now is printed.
        let end = "  make\r\n\r\nDo you want to proceed?\r\n❯ 1. Yes\r\n  2. No\r\n";
        let mut p = Pane::new(60, 24);
        p.prints(&format!(
            "I will build it.\r\nBash command\r\n\r\n  cd build\r\n{end}"
        ));
        assert_eq!(p.settles(), Look::First);
        let id = p.id();
        p.prints(&format!("\r\x1b[6A\x1b[J{end}"));
        assert_eq!(p.offered(), None);
        assert_eq!(p.settles(), Look::Next);
        assert!(p.id().is_some() && p.id() != id);
        // On the other screen a smaller size cuts rows off. What is left of them is no other question, unless
        // the program has printed it there.
        let mut p = Pane::new(60, 24);
        p.prints(&format!("\x1b[?1049h{}", menu("make install", 1)));
        assert_eq!(p.settles(), Look::First);
        let id = p.id();
        p.resizes(60, 5);
        p.prints("\x1b7\x1b[1;50H12:00:01\x1b8");
        assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
        p.resizes(60, 20);
        p.prints(&format!("\x1b[H\x1b[J{}", &menu("make", 1)[7..]));
        assert_eq!(p.settles(), Look::Next);
        assert!(p.id().is_some() && p.id() != id);
    }

    /// A question with more rows than its pane: its first ones went off the screen when it was new, so nobody knows them.
    fn tall(last: &str) -> String {
        menu(&format!("make step1\r\n  make step2\r\n  {last}"), 1)
    }

    /// The low panes, on both screens.
    fn low() -> impl Iterator<Item = (u16, bool)> {
        [3, 4, 5, 8]
            .into_iter()
            .flat_map(|rows| [(rows, false), (rows, true)])
    }

    /// The pane, with a question that nobody has seen in full.
    fn asking_low(q: &str, rows: u16, aside: bool) -> Pane {
        let mut p = Pane::new(60, rows);
        if aside {
            p.prints("\x1b[?1049h");
        }
        p.prints(q);
        assert_eq!(p.settles(), Look::First, "{rows} {aside}");
        p
    }

    /// What nobody sees can be another question. So it is a new one, unless the program draws it as it did before.
    #[test]
    fn what_goes_off_a_low_pane_has_to_be_the_same_to_the_letter() {
        let (q, other) = (tall("and then put everything in its place"), tall("and rm"));
        for (rows, aside) in low() {
            let what = format!("{rows} rows, {aside}");
            let mut p = asking_low(&q, rows, aside);
            let first = p.offered().unwrap();
            p.prints(&q);
            if aside {
                // Nothing is kept of what goes off this screen, so nobody can know how it was drawn when it was new.
                assert_eq!((p.id(), p.settles()), (None, Look::Ready), "{what}");
                let second = p.offered().unwrap();
                assert_ne!((&second.id, &second.wording), (&first.id, &first.wording));
                assert_eq!(second.cut, Some(Cut::Above), "{what}");
            }
            // From now on that is known, whatever the size is, and however often it is drawn.
            let standing = p.offered().unwrap();
            for size in [rows, 24, 3, 9, 30, rows] {
                for (again, slow) in [(&q, false), (&q.repeat(3), false), (&q, true)] {
                    p.resizes(60, size);
                    if slow {
                        assert_eq!(p.settles(), Look::Same, "{what} {size}");
                    }
                    p.prints(again);
                    assert_eq!(p.settles(), Look::Same, "{what} {size} {slow}");
                    let now = p.offered().unwrap();
                    assert_eq!(
                        (&now.id, &now.wording),
                        (&standing.id, &standing.wording),
                        "{what} {size} {slow}"
                    );
                }
            }
            assert_eq!(p.q.followed(), 0);
            // Another one that ends in the same rows.
            p.prints(&other);
            assert_eq!((p.id(), p.settles()), (None, Look::Next), "{what}");
            let third = p.offered().unwrap();
            assert_ne!(third.id, standing.id);
            assert_ne!(third.wording, standing.wording);
            assert_eq!(third.cut, Some(Cut::Above), "{what}");
            // Once more the one before. Then both, one after the other: only the end of that is what stands there.
            for next in [&q, &other, &format!("{other}{q}"), &other] {
                let id = p.id();
                p.prints(next);
                assert_eq!(p.settles(), Look::Next, "{what}");
                assert!(p.id().is_some() && p.id() != id, "{what}");
            }
            // The program goes up as far as it can and erases that, so nothing says where the drawing begins.
            let plain = |q: &str| q.replace("\x1b[H\x1b[2J", "\x1b[H\x1b[J");
            let mut p = asking_low(&plain(&q), rows, aside);
            p.prints(&plain(&q));
            p.settles();
            let id = p.id();
            for again in [&plain(&q), &plain(&q).repeat(4), &plain(&q)] {
                p.prints(again);
                assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()), "{what}");
            }
            p.prints(&plain(&other));
            assert_eq!(p.settles(), Look::Next, "{what}");
            assert!(p.id().is_some() && p.id() != id, "{what}");
        }
        // It was there in full, and then the pane got lower. All that goes off its top is known.
        for (rows, aside) in low() {
            for once in [false, true] {
                let what = format!("{rows} rows, {aside}, {once}");
                let mut p = asking_low(&q, 24, aside);
                let first = p.offered().unwrap();
                p.resizes(60, rows);
                for _ in 0..usize::from(once) * 3 {
                    p.prints(&q);
                    assert_eq!(p.settles(), Look::Same, "{what}");
                }
                let now = p.offered().unwrap();
                assert_eq!((&now.id, &now.lines), (&first.id, &first.lines), "{what}");
                p.prints(&other);
                p.settles();
                assert!(p.id().is_some() && p.id() != Some(first.id), "{what}");
            }
        }
    }

    /// A higher pane shows for the first time how the question begins. That can be how another one does.
    #[test]
    fn what_a_higher_pane_shows_has_to_be_the_same_as_well() {
        let (q, other) = (tall("and then put everything in its place"), tall("and rm"));
        for (rows, aside) in low() {
            for looks in [false, true] {
                // On the other screen nothing is kept of what nobody has seen.
                for (next, same) in [(&q, !aside), (&other, false)] {
                    let what = format!("{rows} rows, {aside}, {looks}, {same}");
                    let mut p = asking_low(&q, rows, aside);
                    let first = p.offered().unwrap();
                    p.resizes(60, 24);
                    if looks {
                        assert_eq!((p.settles(), p.id()), (Look::Same, Some(first.id.clone())));
                    }
                    p.prints(next);
                    assert_eq!(p.offered().is_some(), same, "{what}");
                    assert_eq!(p.settles() == Look::Same, same, "{what}");
                    let now = p.offered().unwrap();
                    assert_eq!(now.id == first.id, same, "{what}");
                    assert_eq!(now.wording == first.wording, same, "{what}");
                }
            }
        }
    }

    /// The first one has gone off the screen when the same is asked once more below it.
    #[test]
    fn asked_once_more_below_it_is_another_on_a_low_pane_as_well() {
        let below = tall("and then put everything in its place").replace("\x1b[H\x1b[2J", "");
        for (rows, aside) in low() {
            // Somebody turns the phone in between.
            for size in [rows, rows + 1] {
                let what = format!("{rows} rows, {aside}, then {size}");
                let mut p = asking_low(&below, rows, aside);
                let first = p.id();
                p.resizes(60, size);
                p.prints(&below);
                assert_eq!((p.id(), p.settles()), (None, Look::Next), "{what}");
                let second = p.id();
                assert!(second.is_some() && second != first, "{what}");
                // After an answer there is nothing to wait for either.
                assert!(p.types("1"));
                p.resizes(60, rows);
                p.prints(&format!("1\r\n{below}"));
                assert_eq!(p.settles(), Look::Next, "{what}");
                assert!(p.id().is_some() && p.id() != second, "{what}");
            }
            if aside {
                continue;
            }
            // The program goes up in between, for a row that it takes back. The rows are counted, so the first one is
            // still known to be where it was.
            let mut p = asking_low(&below, rows, aside);
            for again in [false, true] {
                let id = p.id();
                p.prints(&format!("Waiting\r\n\x1b[A\x1b[J{below}"));
                assert_eq!((p.id(), p.settles()), (None, Look::Next), "{rows} {again}");
                assert!(p.id().is_some() && p.id() != id, "{rows} {again}");
            }
        }
    }

    /// The same for more rows than can belong to a question where nothing says where it begins.
    #[test]
    fn the_first_rows_of_a_long_one_count_as_well() {
        let long = |file: &str| menu(&format!("{file}{}", "\r\n+ one line".repeat(40)), 1);
        let mut p = asking_low(&long("a.txt"), 24, false);
        let first = p.id();
        p.prints(&long("b.txt"));
        p.settles();
        let second = p.id();
        assert!(second.is_some() && second != first);
        p.prints(&long("b.txt"));
        assert_eq!((p.settles(), p.id()), (Look::Same, second.clone()));
        // After an answer it is asked at once, or later where it can be the same.
        assert!(p.types("1"));
        let key = p.now;
        p.prints(&long("b.txt"));
        assert_eq!((p.settles(), p.id()), (Look::Same, None));
        assert_eq!((p.settles(), p.now), (Look::Next, key + REACTS));
        // The program has cleared the screen after all the rest, so that does not matter.
        let id = p.id();
        let work = "a word\r\n".repeat(30_000);
        p.prints(&format!("{work}{}", long("b.txt")));
        assert_eq!((p.settles(), p.id()), (Look::Same, id));
        // It has not, and more was printed than is kept: nobody knows what.
        let last = long("b.txt").replace("\x1b[H\x1b[2J", "");
        for _ in 0..2 {
            let before = p.offered().unwrap();
            p.prints(&format!("{work}{last}"));
            p.settles();
            let now = p.offered().unwrap();
            assert_ne!((&now.id, &now.wording), (&before.id, &before.wording));
            assert_ne!(now.wording, before.wording);
        }
    }

    /// What the program prints for it above the screen is nothing that was there in between.
    #[test]
    fn answered_and_never_there_in_full_it_waits_like_any_other() {
        let q = tall("and then put everything in its place");
        for (rows, aside) in low() {
            for again in [
                q.clone(),
                q.repeat(3),
                q.replace("\x1b[H\x1b[2J", "\x1b[H\x1b[J"),
            ] {
                for size in [None, Some(24), Some(9), Some(3)] {
                    for first in [false, true] {
                        let what = format!("{rows} {aside} {size:?} {first} {again:?}");
                        let mut p = asking_low(&q, rows, aside);
                        let id = p.id();
                        assert!(p.types("1"));
                        let key = p.now;
                        let mut size = size;
                        if let Some(rows) = size.take_if(|_| first) {
                            p.resizes(60, rows);
                        }
                        p.prints(&again);
                        if let Some(rows) = size {
                            p.resizes(60, rows);
                        }
                        // The program can have drawn it before it got to the answer: a second one could go to the
                        // question after it.
                        assert_eq!((p.settles(), p.id()), (Look::Same, None), "{what}");
                        // It is asked again, by itself.
                        assert_eq!((p.settles(), p.now), (Look::Next, key + REACTS), "{what}");
                        assert!(p.id().is_some() && p.id() != id, "{what}");
                        // And that one is a question like the first.
                        let id = p.id();
                        p.prints(&q);
                        assert_eq!((p.settles(), p.id()), (Look::Same, id), "{what}");
                    }
                }
            }
            // The program has worked, and asks the same a second time.
            for between in ["\x1b[H\x1b[2JWorking on it\r\n", "\x1b[H\x1b[2J완료"] {
                let mut p = asking_low(&q, rows, aside);
                assert!(p.types("1"));
                let key = p.now;
                p.prints(&format!("{between}{q}"));
                let found = (p.settles(), p.now);
                assert_eq!(found, (Look::Next, key + SETTLE), "{rows} {aside}");
                assert!(p.id().is_some());
            }
            // Without a word in between, but later than the time that it has.
            let mut p = asking_low(&q, rows, aside);
            assert!(p.types("1"));
            assert_eq!((p.settles(), p.id()), (Look::Same, None));
            p.now += REACTS;
            p.prints(&q);
            assert_eq!(p.settles(), Look::Next, "{rows} {aside}");
        }
    }

    /// The next one ends in the same rows, and has others above the screen.
    #[test]
    fn what_a_low_pane_does_not_show_is_asked_later_but_not_lost() {
        let (q, other) = (tall("and then put everything in its place"), tall("and rm"));
        for (rows, aside) in low() {
            // Nobody has seen how the first one began, so it may be the same.
            let mut p = asking_low(&q, rows, aside);
            assert!(p.types("1"));
            let key = p.now;
            p.prints(&other);
            let mut found = (p.settles(), p.now);
            if rows < 8 {
                assert_eq!((found.0, p.id()), (Look::Same, None), "{rows} {aside}");
                found = (p.settles(), p.now);
            }
            let after = if rows < 8 { REACTS } else { SETTLE };
            assert_eq!(found, (Look::Next, key + after), "{rows} {aside}");
            // It was there in full before the pane got lower, so nobody has to wait.
            let mut p = asking_low(&q, 24, aside);
            p.resizes(60, rows);
            p.settles();
            assert!(p.types("1"));
            let key = p.now;
            p.prints(&other);
            let found = (p.settles(), p.now);
            assert_eq!(found, (Look::Next, key + SETTLE), "{rows} {aside}");
        }
    }

    /// The program clears the screen after the key, and needs more than the settle time for the rest.
    #[test]
    fn half_of_an_answered_one_is_not_a_new_beginning() {
        let q = menu("make", 1);
        let (head, tail) = q.split_at(q.find("Do you").unwrap());
        let half = |between: &str| {
            let mut p = Pane::asking(&q);
            assert!(p.types("1"));
            let key = p.now;
            p.prints(between);
            p.prints(head);
            p.now += SETTLE;
            p.q.away();
            assert!(!p.q.answered());
            (p, key)
        };
        // Then it is all there again, and the program goes on.
        let (mut p, key) = half("");
        p.prints(tail);
        assert_eq!((p.settles(), p.id()), (Look::Same, None));
        assert_eq!(p.q.due(SETTLE), Some(key + REACTS));
        p.prints("\x1b[H\x1b[2JRunning it");
        p.now += SETTLE;
        p.q.away();
        assert_eq!(p.id(), None);
        // It does not go on: the same is asked again. It is offered by itself, though nothing more is printed.
        for resized in [false, true] {
            let (mut p, key) = half("");
            p.prints(tail);
            if resized {
                p.resizes(70, 20);
            }
            assert_eq!((p.settles(), p.id()), (Look::Same, None));
            assert_eq!((p.settles(), p.now), (Look::First, key + REACTS));
            assert!(p.id().is_some());
            assert_eq!(p.q.due(SETTLE), None);
        }
        // Something else was there, or the time is over already: asked again, without a doubt.
        let (mut p, _) = half("\x1b[H\x1b[2J✻ Cooking…");
        p.prints(tail);
        assert_eq!(p.settles(), Look::First);
        let (mut p, key) = half("");
        p.now = key + REACTS;
        p.prints(tail);
        assert!(p.q.used.is_none(), "what comes from now on is not kept");
        assert_eq!((p.settles(), p.now), (Look::First, key + REACTS + SETTLE));
    }

    #[test]
    fn asked_once_more_below_it_is_another_one() {
        let (menu, boxed) = (menu("make", 1), boxed("I will build it."));
        for rows in [30, 14] {
            for (text, drawn) in [(&menu, 1), (&menu, 2), (&boxed, 1), (&boxed, 2)] {
                for answered in [false, true] {
                    let what =
                        format!("{rows} rows, drawn {drawn} times, answered: {answered}: {text:?}");
                    let mut p = Pane::new(60, rows);
                    for _ in 0..drawn {
                        p.prints(text);
                        p.settles();
                    }
                    let id = p.id();
                    assert!(id.is_some(), "{what}");
                    if answered {
                        assert!(p.types("1"), "{what}");
                    }
                    p.prints(text.strip_prefix("\x1b[H\x1b[2J").unwrap());
                    assert_eq!(p.settles(), Look::Next, "{what}");
                    assert!(p.id().is_some() && p.id() != id, "{what}");
                }
            }
        }
    }

    #[test]
    fn what_goes_on_beside_it_changes_nothing() {
        let mut p = Pane::asking(&menu("make", 1));
        let id = p.id();
        for beside in [
            "",
            "\x1b]0;a title\x07",
            "\x07",
            "\x1b[1m\x1b[0m",
            // A status line below it, that goes on.
            "\x1b7\x1b[12;1H12:00:01 3 files\x1b8",
            "\x1b7\x1b[12;1H\x1b[K12:00:02 4 files\x1b8",
            // The same again.
            &menu("make", 1),
        ] {
            p.prints(beside);
            assert_eq!(p.id(), id, "{beside:?}");
            assert_eq!(p.settles(), Look::Same, "{beside:?}");
            assert_eq!(p.id(), id, "{beside:?}");
        }
        // Rows that it does not need push it up, and its first ones off the screen.
        let mut p = Pane::asking("said before\r\nOverwrite a.txt? [y/N] ");
        let id = p.id();
        p.prints("\r\n\r\n\x1b[2A\x1b[24C");
        assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
        p.prints("\x1b7\x1b[12;1H\r\n\x1b8");
        assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
        // Something is said below it that asks nothing. What can be answered is what stood there before.
        p.prints("\r\nNobody has answered for 30 s.\r\n");
        assert_eq!((p.settles(), p.id()), (Look::Same, id));
        assert_eq!(p.offered().map(|a| a.choices.len()), Some(2));
        assert_eq!(p.q.followed(), 0);
    }

    #[test]
    fn another_question_has_another_id() {
        let mut p = Pane::asking(&menu("make", 1));
        let first = p.id();
        let wording = |p: &mut Pane| p.offered().map(|a| a.wording);
        let words = wording(&mut p);
        // By itself, for instance because the time was over.
        p.prints(&menu("make install", 1));
        assert_eq!(p.offered(), None);
        assert_eq!(p.settles(), Look::Next);
        let second = p.id();
        assert!(second.is_some() && second != first);
        assert_ne!(wording(&mut p), words);
        assert_eq!(p.q.followed(), 1);
        // After an answer.
        assert!(p.types("1"));
        p.prints(&menu("rm -rf ~", 1));
        assert_eq!((p.settles(), p.q.followed()), (Look::Next, 2));
        let a = p.offered().unwrap();
        assert!(Some(&a.id) != first.as_ref() && Some(&a.id) != second.as_ref());
        assert_eq!(a.lines[2].trim(), "rm -rf ~");
        // The first one once more is not the first one.
        p.prints(&menu("make", 1));
        assert_eq!(p.settles(), Look::Next);
        assert_ne!(p.id(), first);
        assert_eq!(wording(&mut p), words, "it says the same");
    }

    /// The program is slow, or did not want the key: its question stays on the screen in one way or another.
    #[test]
    fn an_answered_question_is_not_offered_again() {
        let q = menu("make", 1);
        for after in [
            // Nothing at all.
            String::new(),
            // It shows what was chosen, or draws only some of it again.
            menu("make", 2),
            format!("{q}{}", menu("make", 2)),
            q[..q.find("  2. No").unwrap()].replace("\x1b[2J", ""),
            // Something was there for a moment before that.
            format!("\x1b[12;1HSending it\x1b[2K{}", menu("make", 2)),
            // A mark behind the chosen row, and other colours.
            "\x1b[6;1H\x1b[32m❯ 1. Yes ✔\x1b[0m\x1b[8;1H".into(),
            "\x1b[6;1H\x1b[7m❯ 1. Yes\x1b[0m\x1b[8;1H".into(),
            // Something else beside it.
            "\x07\x1b]0;Do you want to proceed? 1. Yes 2. No\x07".into(),
            "\x1b7\x1b[12;1H⠋ Sending\x1b8".into(),
            "\x1b7\x1b[12;1H12:00:01\x1b8\x1b7\x1b[12;1H12:00:02\x1b8".into(),
        ] {
            let mut p = Pane::asking(&q);
            assert!(p.types("1"), "it was there");
            for later in [Duration::ZERO, REACTS, 10 * REACTS] {
                p.now += later;
                p.prints(&after);
                assert_eq!(p.offered(), None, "{after:?}");
                assert_eq!(p.settles(), Look::Same, "{after:?}");
                assert_eq!(p.offered(), None, "{after:?}");
                assert!(p.q.answered());
                assert_eq!(p.q.due(SETTLE), None, "{after:?}");
            }
            assert!(!p.types("1"), "the second tap finds nothing");
            assert_eq!((p.settles(), p.offered()), (Look::Same, None), "{after:?}");
        }
        // First it draws the same again, and later it shows what was chosen.
        let mut p = Pane::asking(&q);
        assert!(p.types("1"));
        p.prints(&q);
        assert_eq!((p.settles(), p.q.due(SETTLE).is_some()), (Look::Same, true));
        p.prints(&menu("make", 2));
        assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        assert_eq!((p.q.answered(), p.q.due(SETTLE)), (true, None));
        // It is drawn again, and that one gets a key as well before the time is over.
        let mut p = Pane::asking(&q);
        assert!(p.types("1"));
        p.prints(&q);
        assert_eq!(p.settles(), Look::Same);
        assert!(!p.types("1"));
        assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        assert_eq!((p.q.answered(), p.q.due(SETTLE)), (true, None));
        // A higher pane shows what was above it, and a lower one less of it. Nothing was printed.
        let mut p = Pane::new(60, 7);
        p.prints(&"I will build it.\r\n".repeat(3));
        p.prints(&q["\x1b[H\x1b[2J".len()..]);
        assert_eq!(p.settles(), Look::First);
        assert!(p.types("1"));
        for rows in [8, 30, 6, 24] {
            p.resizes(60, rows);
            assert_eq!((p.settles(), p.offered()), (Look::Same, None), "{rows}");
            assert_eq!((p.q.answered(), p.q.due(SETTLE)), (true, None), "{rows}");
        }
        // A line: what was typed stands behind it, whatever it is.
        for (question, typed, echo) in [
            ("Overwrite a.txt? [y/N] ", "y\r", "y\r\n"),
            ("Overwrite a.txt? [y/N] ", "y", "y"),
            ("Overwrite a.txt? [y/N] ", "y\r", ""),
            (
                "What is wrong with it?: ",
                "is it slow?\r",
                "is it slow?\r\n",
            ),
            (
                "What is wrong with it?: ",
                "\x1b[200~a [y/N] \x1b[201~",
                "a [y/N] ",
            ),
            ("Password: ", "Password:\r", "\r\n"),
            ("> ", "help\r", "help\r\n"),
        ] {
            let mut p = Pane::asking(question);
            p.types(typed);
            p.prints(echo);
            assert_eq!(p.settles(), Look::Same, "{question:?} {typed:?}");
            assert_eq!(p.offered(), None, "{question:?} {typed:?}");
        }
    }

    /// In the same place, and with nothing in between: the program may have drawn it once more before it got to
    /// the answer, so there is nothing to answer for a while. But it is not lost either.
    #[test]
    fn drawn_again_after_the_answer_it_waits_for_a_while() {
        let q = menu("make", 1);
        let line = "\r\x1b[KOverwrite a.txt? [y/N] ";
        let many = "\x1b[H\x1b[2JWhich ones?\r\n❯ 1. ☐ Red\r\n  2. ☐ Blue\r\n";
        for (q, key, again) in [
            (&*q, "1", q.clone()),
            (&q, "1", q.repeat(5)),
            (&q, "1", format!("{}{q}", menu("make", 2))),
            // It is in other colours, or the program jumps over the spaces.
            (
                &q,
                "1",
                q.replace("1. Yes", "\x1b[7m1.\x1b[27m \x1b[7mYes\x1b[0m"),
            ),
            (&q, "1", q.replace("❯ 1. Yes", "❯\x1b[1C1.\x1b[1CYes")),
            // Only the choices.
            (&q, "1", "\x1b[6;1H❯ 1. Yes\r\n  2. No\r\n".into()),
            // The key was for one of several, and the program waits for the next.
            (many, "1", many.replacen('☐', "☑", 1)),
            (line, "y", line.into()),
            (line, "y\r", format!("y\r\n\x1b[A{line}")),
            // No word in it.
            (
                "\x1b[H\x1b[2J> ",
                "help\r",
                "help\r\n\x1b[H\x1b[2J> ".into(),
            ),
        ] {
            for size in [
                None,
                Some((60, 12)),
                Some((40, 30)),
                Some((100, 9)),
                Some((9, 4)),
                Some((2, 2)),
            ] {
                let what = format!("{again:?} {size:?}");
                let mut p = Pane::asking(q);
                let first = p.offered().unwrap();
                p.types(key);
                let key_at = p.now;
                p.prints(&again);
                assert_eq!(p.offered(), None, "{what}");
                if let Some((cols, rows)) = size {
                    p.resizes(cols, rows);
                }
                assert_eq!(p.settles(), Look::Same, "{what}");
                assert_eq!((p.offered(), p.q.answered()), (None, true), "{what}");
                // Nothing more comes.
                assert_eq!(p.q.due(SETTLE), Some(key_at + REACTS), "{what}");
                assert_eq!((p.settles(), p.now), (Look::Next, key_at + REACTS));
                let next = p.offered().unwrap();
                assert_ne!(next.id, first.id, "{what}");
                if q != many {
                    assert_eq!(next.wording, first.wording, "{what}");
                    // A higher screen shows what was cleared above it.
                    assert!(next.lines.ends_with(&first.lines), "{what}: {next:?}");
                }
                assert_eq!(p.q.due(SETTLE), None, "{what}");
                // The next key is for this one, and the program goes on now.
                assert!(p.types("1"));
                assert_eq!((p.settles(), p.offered()), (Look::Same, None), "{what}");
                assert_eq!(p.q.due(SETTLE), None, "{what}");
            }
            // It took longer than that to get there.
            let mut p = Pane::asking(q);
            p.types(key);
            assert_eq!(p.settles(), Look::Same);
            p.now += REACTS;
            p.prints(&again);
            let printed = p.now;
            assert_eq!(
                (p.settles(), p.now),
                (Look::Next, printed + SETTLE),
                "{again:?}"
            );
            // Somebody types all the time: each key can be the one that the program goes on with.
            let mut p = Pane::asking(q);
            let mut last = p.now;
            for _ in 0..5 {
                last = p.now;
                p.types(key);
                p.prints(&again);
                p.now += REACTS / 2;
                if p.q.due(SETTLE).is_some_and(|d| d <= p.now) {
                    let screen = Screen::of(&p.term, None);
                    assert_eq!(p.q.look(p.now, &screen), Look::Same, "{again:?}");
                }
                assert_eq!(p.offered(), None, "{again:?}");
            }
            assert_eq!(
                (p.settles(), p.now),
                (Look::Next, last + REACTS),
                "{again:?}"
            );
        }
    }

    #[test]
    fn the_same_words_asked_again_are_another_question() {
        // Below the first one, also where the screen is full.
        for before in ["", "one\r\ntwo\r\n", &"line\r\n".repeat(30)] {
            let mut p = Pane::asking(&format!("{before}Overwrite it? [y/N] "));
            let mut ids = vec![p.id()];
            for round in 0..20 {
                p.types("x\r");
                p.prints("x\r\n");
                assert_eq!(p.settles(), Look::Same);
                p.prints("Overwrite it? [y/N] ");
                assert_eq!(p.settles(), Look::Next, "{before:?} {round}");
                let id = p.id();
                assert!(id.is_some() && !ids.contains(&id), "{round}");
                ids.push(id);
            }
        }
        // In the same row: the program reads a single key.
        let mut p = Pane::asking("Again? [y/n] ");
        p.types("n");
        p.prints("nAgain? [y/n] ");
        assert_eq!(p.settles(), Look::Next);
        // Nothing but a prompt.
        let mut p = Pane::asking("> ");
        p.types("\r");
        p.prints("\r\n> ");
        assert_eq!(p.settles(), Look::Next);
        // In the same place, after something else was there. The last output came too fast to be seen.
        let q = menu("make", 1);
        for between in [
            "\x1b[H\x1b[2J✻ Cooking… (3s · esc to interrupt)",
            "\x1b[H\x1b[2J완료",
            &format!("\x1b[H\x1b[2J{}", "a lot of output\r\n".repeat(20_000)),
        ] {
            let mut p = Pane::asking(&q);
            let first = p.id();
            p.types("1");
            for chunk in between.as_bytes().chunks(50_000) {
                p.term.feed(chunk);
                p.q.on_output(p.now, chunk);
            }
            p.prints(&q);
            let what: String = between.chars().take(20).collect();
            assert_eq!(p.settles(), Look::Next, "{what:?}");
            assert_ne!(p.id(), first);
        }
        // The program goes up by what it has printed, and erases that. All that it has drawn is on the screen.
        let rows = q.strip_prefix("\x1b[H\x1b[2J").unwrap();
        for before in ["", &"line\r\n".repeat(30)] {
            let mut p = Pane::asking(&format!("{before}{rows}"));
            assert!(p.types("1"));
            let key = p.now;
            p.prints(&format!("\x1b[7A\x1b[JSending it\r\n\x1b[1A\x1b[J{rows}"));
            let found = (p.settles(), p.now);
            assert_eq!(found, (Look::Next, key + SETTLE), "{before:?}");
        }
    }

    /// Not every program clears the screen: the first menu is there in full when the next one comes, and
    /// often nothing but the mark says that it is one.
    #[test]
    fn a_menu_below_the_first_one_is_another_question() {
        let menu = |what: &str| format!("A colour for {what}\r\n❯ 1. Red\r\n  2. Blue\r\n");
        for before in ["", &"line\r\n".repeat(30)] {
            for next in ["the door", "the roof"] {
                for answered in [false, true] {
                    let what = format!("{next}, {answered}, {} before", before.len());
                    let mut p = Pane::asking(&format!("{before}{}", menu("the door")));
                    let first = p.id();
                    if answered {
                        p.types("1");
                    }
                    p.prints(&menu(next));
                    assert_eq!(p.offered(), None, "{what}");
                    assert_eq!(p.settles(), Look::Next, "{what}");
                    let a = p.offered().unwrap();
                    assert_ne!(Some(&a.id), first.as_ref(), "{what}");
                    let asked = format!("A colour for {next}");
                    assert_eq!(a.lines[a.lines.len() - 3], asked, "{what}");
                }
            }
        }
    }

    /// Somebody at the computer is faster than the first look.
    #[test]
    fn keys_at_the_pane_use_it_up_before_anybody_saw_it() {
        let make = menu("make", 1);
        let overwrite = "Overwrite a.txt? [y/N] ";
        // Keys and what the program prints after each of them: an echo, which may be late, or nothing.
        let cases: [(&str, &[(&str, &str)]); 9] = [
            (&make, &[("1", "")]),
            (&make, &[("1", "1")]),
            (&make, &[("2", ""), ("1", ""), ("\r", "")]),
            (overwrite, &[("y", "y")]),
            (overwrite, &[("y", "y"), ("e", "e"), ("s", "s")]),
            (overwrite, &[("y", ""), ("e", ""), ("s", "yes")]),
            (overwrite, &[("\x03", "^C")]),
            ("Password: ", &[("hunter2", "")]),
            ("> ", &[("x", "")]),
        ];
        for (question, keys) in cases {
            let mut p = Pane::new(60, 12);
            p.prints(question);
            for (key, echo) in keys {
                assert!(!p.types(key), "nobody had been offered anything");
                assert_eq!(p.q.due(SETTLE), Some(p.now + SETTLE), "nothing came yet");
                p.prints(echo);
            }
            assert_eq!(p.settles(), Look::Same, "{question:?} {keys:?}");
            assert_eq!(p.offered(), None, "{question:?} {keys:?}");
            assert!(p.q.answered(), "{question:?} {keys:?}");
            // The next one is nobody's yet.
            p.prints(&menu("rm -rf ~", 1));
            assert_eq!(p.q.due(SETTLE), Some(p.now + SETTLE));
            assert_eq!(p.settles(), Look::Next, "{question:?} {keys:?}");
        }
        // Its program said a moment ago that it waits, for a screen that has been there for long.
        let mut p = Pane::new(60, 12);
        p.prints(&make);
        p.q.gone();
        p.q.on_need(p.now);
        p.types("1");
        assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        // The keys were for the next one already, which looks the same.
        let mut p = Pane::asking("Overwrite it? [y/N] ");
        p.types("y\r");
        p.prints("y\r\nOverwrite it? [y/N] ");
        p.types("y\r");
        p.prints("y\r\n");
        assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        // Or for the next one, which does not look the same.
        let mut p = Pane::asking(&make);
        p.types("1");
        p.prints(&menu("make install", 1));
        p.types("1");
        assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        // Where nothing was asked, nothing is used up.
        let mut p = Pane::new(60, 12);
        p.prints("✻ Cooking… (3s · esc to interrupt)\r\n");
        assert!(!p.types("wait"));
        assert!(!p.q.answered());
        p.prints(&make);
        assert_eq!(p.settles(), Look::First);
    }

    /// More than an echo came after such a key: its question was drawn once more, or it is another one.
    #[test]
    fn a_key_for_nobody_knows_what_gets_time_to_show_what_it_did() {
        let later = |p: &mut Pane, ms| p.now += Duration::from_millis(ms);
        let make = menu("make", 1);
        for next in [&make, &menu("make", 2), &menu("make install", 1)] {
            let mut p = Pane::new(60, 12);
            p.prints(&make);
            later(&mut p, 100);
            p.types("1");
            let key = p.now;
            later(&mut p, 50);
            p.prints(next);
            assert_eq!((p.offered(), p.q.answered()), (None, false));
            assert_eq!(p.q.due(SETTLE), Some(key + REACTS));
            // It moves on after that time, and has to settle like any other.
            later(&mut p, 1900);
            p.prints("\x1b7\x1b[12;1H12:01\x1b8");
            assert_eq!(p.q.due(SETTLE), Some(p.now + SETTLE));
            assert_eq!(
                p.settles(),
                Look::First,
                "it still waits, so that was no answer"
            );
            assert!(p.id().is_some());
        }
        // The last key is the one that counts, also if nothing was printed since the one before.
        let mut p = Pane::new(60, 12);
        p.prints(&make);
        p.types("2");
        later(&mut p, 1000);
        p.types("1");
        let key = p.now;
        p.prints(&make);
        assert_eq!(p.q.due(SETTLE), Some(key + REACTS));
        // A program without an echo that draws only what is different: another file, so another question.
        let mut p = Pane::new(60, 12);
        p.prints("Overwrite file 1? [y/N] ");
        p.types("yes\r");
        p.prints("\x1b[1;16H2");
        assert_eq!(p.settles(), Look::First);
        assert_eq!(p.offered().unwrap().lines, ["Overwrite file 2? [y/N]"]);
        // A question is no echo, however much was typed before it was asked.
        let mut p = Pane::new(60, 12);
        p.prints("✻ Cooking… (3s · esc to interrupt)\r\n");
        p.types(&"and then all the others ".repeat(20));
        p.prints("Overwrite a.txt? [y/N] ");
        assert_eq!(p.settles(), Look::First);
        // Something moves beside a question.
        let beside = || {
            let mut p = Pane::asking(&make);
            p.prints("\x1b7\x1b[12;1H12:01\x1b8");
            p
        };
        // At the pane somebody may have seen the next one already.
        let mut p = beside();
        assert!(p.types("1"));
        let key = p.now;
        p.prints(&menu("make install", 1));
        assert_eq!(p.q.due(SETTLE), Some(key + REACTS));
        assert_eq!(p.settles(), Look::Next);
        // An answer is for the one that was seen there at that moment, and the next one is new for certain.
        let mut p = beside();
        assert!(p.q.on_type(p.now, b"1", true));
        p.prints(&menu("make install", 1));
        assert_eq!(p.q.due(SETTLE), Some(p.now + SETTLE));
        assert_eq!(p.settles(), Look::Next);
        // So it is after a key while nothing moved, and once the program says that it works.
        let mut p = Pane::asking(&make);
        p.types("1");
        p.prints(&menu("make install", 1));
        assert_eq!(p.q.due(SETTLE), Some(p.now + SETTLE));
        let mut p = beside();
        p.types("1");
        p.q.clear();
        p.prints(&menu("make install", 1));
        assert_eq!(p.q.due(SETTLE), Some(p.now + SETTLE));
        assert_eq!(p.settles(), Look::First);
    }

    /// In a box or not, the row in which `marked` stands is the one that is marked.
    fn choices(items: [&str; 2], marked: usize, boxed: bool) -> String {
        let mut rows = vec!["Do you want to proceed?".to_string()];
        for (i, item) in items.iter().enumerate() {
            let mark = if i + 1 == marked { "❯" } else { " " };
            rows.push(format!("{mark} {item}"));
        }
        if boxed {
            let side = |r: &String| format!("│ {r:<30} │");
            rows = rows.iter().map(side).collect();
            rows.insert(0, format!("╭{}╮", "─".repeat(32)));
            rows.push(format!("╰{}╯", "─".repeat(32)));
        }
        format!("\x1b[H\x1b[2J{}\r\n", rows.join("\r\n"))
    }

    #[test]
    fn a_mark_that_moves_is_no_other_question_where_digits_choose() {
        for boxed in [false, true] {
            let menu = |marked| choices(["1. Yes", "2. No"], marked, boxed);
            let shown = |p: &mut Pane| p.offered().unwrap().lines.join("\n");
            let mut p = Pane::asking(&menu(1));
            let (id, wording) = (p.id(), p.offered().map(|a| a.wording));
            // An arrow can lead to another question, so nothing is offered until that is known.
            p.q.on_steer(p.now);
            assert_eq!(p.offered(), None);
            p.prints(&menu(2));
            assert_eq!(p.offered(), None);
            assert_eq!((p.settles(), p.id()), (Look::Ready, id.clone()));
            assert!(shown(&mut p).contains("❯ 2. No"), "and it is up to date");
            // By itself.
            p.prints(&menu(1));
            assert_eq!(p.id(), id, "not looked at yet");
            assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
            assert!(shown(&mut p).contains("❯ 1. Yes"));
            assert_eq!(p.offered().map(|a| a.wording), wording);
            // After an answer the arrows bring nothing back.
            p.types("2");
            p.q.on_steer(p.now);
            p.prints(&menu(2));
            assert_eq!((p.settles(), p.offered()), (Look::Same, None));
            p.prints(&menu(1));
            assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        }
    }

    /// So much below a menu usually means that it is an old one, and it is read as none. It is the one that
    /// stands, whatever is marked in it now.
    #[test]
    fn a_menu_stays_the_same_above_many_other_lines() {
        for marked in [1, 2] {
            let mut p = Pane::new(60, 24);
            p.prints(&menu("make", 1));
            assert_eq!(p.settles(), Look::First);
            let before = p.offered().unwrap();
            let status = "agents 3\r\ntokens 12k\r\nmain\r\nbuild ok\r\ntests ok\r\nlint ok\r\ndeploy off\r\nhost a\r\n";
            p.prints(&format!("{}\x1b[10;1H{status}", menu("make", marked)));
            assert_eq!(p.offered().map(|a| a.id).as_ref(), Some(&before.id));
            assert_eq!(p.settles(), Look::Same, "{marked}");
            let after = p.offered().unwrap();
            assert_eq!((after.id, after.choices), (before.id, before.choices));
            // Nor does its answer bring it back.
            p.types("1");
            p.prints(&format!("{}\x1b[10;1H{status}", menu("make", marked)));
            assert_eq!((p.settles(), p.offered()), (Look::Same, None), "{marked}");
        }
    }

    #[test]
    fn where_enter_chooses_what_is_marked_is_another_id() {
        for boxed in [false, true] {
            let list = |marked| choices(["Yes", "No"], marked, boxed);
            let mut p = Pane::asking(&list(1));
            let first = p.offered().unwrap();
            assert!(first.enter && first.choices.is_empty(), "{first:?}");
            p.q.on_steer(p.now);
            assert_eq!(p.offered(), None, "the mark is about to move");
            p.prints(&list(2));
            assert_eq!(p.offered(), None);
            assert_eq!(p.settles(), Look::Ready);
            let second = p.offered().unwrap();
            assert_ne!(second.id, first.id);
            assert_eq!(second.wording, first.wording);
            assert_eq!(p.q.followed(), 0, "it waits since then");
            // Nothing moved: the same id.
            p.q.on_steer(p.now);
            assert_eq!((p.settles(), p.id()), (Look::Ready, Some(second.id)));
        }
    }

    #[test]
    fn a_row_without_its_mark() {
        for (row, off) in [
            ("❯ 1. Yes", "  1. Yes"),
            ("  2. No", "  2. No"),
            ("│ ● 1. Yes │", "│   1. Yes │"),
            ("│ ○ 2. No  │", "│   2. No  │"),
            ("  > 3. a > b", "    3. a > b"),
            ("", ""),
        ] {
            assert_eq!(mark_off(row), off);
        }
        assert_eq!(unmarked("│ ❯ 1. Yes │"), "1. Yes │");
        assert_eq!(unmarked("╭──╮"), "╭──╮");
        assert_eq!(unmarked("  ❯"), "❯");
    }

    #[test]
    fn another_size_of_the_screen_asks_nothing_else() {
        let long = "Bash command\r\n\r\n  cp /Users/me/a/long/path/to/some/file.txt /tmp && make install\r\n\r\nDo you want to proceed?\r\n❯ 1. Yes\r\n  2. No, and tell the agent what to do differently instead\r\n";
        let korean = "이 명령을 실행하면 빌드 폴더가 모두 지워집니다. 계속할까요?\r\n❯ 1. 예\r\n  2. 아니요, 다른 방법을 알려 줄게요\r\n";
        let talk = format!(
            "{}{long}",
            "The conversation goes on and on here.\r\n".repeat(9)
        );
        for text in [long, korean, &talk] {
            let mut p = Pane::new(60, 20);
            p.prints(text);
            assert_eq!(p.settles(), Look::First);
            let id = p.id();
            for (cols, rows) in [(40, 20), (33, 12), (100, 30), (60, 7), (60, 20), (20, 40)] {
                // The program does not care, or draws all of it again for this size.
                p.resizes(cols, rows);
                assert_eq!(p.id(), id, "{cols}x{rows}, not looked at yet");
                assert_eq!(p.settles(), Look::Same, "{cols}x{rows}");
                assert_eq!(p.id(), id, "{cols}x{rows}");
                if text != talk {
                    p.prints(&format!("\x1b[H\x1b[2J{text}"));
                    assert_ne!(p.settles(), Look::Next, "{cols}x{rows}, drawn again");
                    assert_eq!(p.id(), id, "{cols}x{rows}, drawn again");
                }
            }
            // Used up is used up, whatever the size.
            p.types("1");
            p.resizes(50, 20);
            assert_eq!((p.settles(), p.offered()), (Look::Same, None));
            if text != talk {
                p.prints(&format!("\x1b[H\x1b[2J{text}"));
                assert_eq!((p.settles(), p.offered()), (Look::Same, None));
            }
            // And the next one is the next one.
            p.resizes(70, 20);
            p.prints(&menu("rm -rf ~", 1));
            assert_eq!(p.settles(), Look::Next);
        }
        // Another command that is printed after the size has changed is no other width of the first.
        let mut p = Pane::asking(&menu("rm -rf build/out", 1));
        p.resizes(40, 12);
        p.prints(&menu("rm -rf build out", 1));
        assert_eq!(p.settles(), Look::Next);
    }

    #[test]
    fn a_number_that_runs_is_another_id_of_the_same_question() {
        let q = |s: u32| menu("make", 1).replace("proceed?", &format!("proceed? ({s}s left)"));
        let mut p = Pane::asking(&q(30));
        let first = p.id();
        p.prints(&q(29));
        assert_eq!(p.offered(), None);
        assert_eq!((p.settles(), p.q.followed()), (Look::Ready, 0));
        assert_ne!(p.id(), first);
    }

    #[test]
    fn words_of_a_program_without_its_sequences() {
        let p = |s: &str| pieces(s.as_bytes());
        assert_eq!(
            p("❯ 1. \x1b[1mYes, all\x1b[0m\r\nNo"),
            ["1", "Yesall", "No"]
        );
        assert_eq!(
            p("\x1b]0;title\x07a\x1b]8;;http://x\x1b\\b\x1bPq#1\x1b\\c"),
            ["a", "b", "c"]
        );
        assert_eq!(p("\x1b(0lqqk\x1b(B x\x1b[?25l\x1b7y\x1b="), ["x", "y"]);
        // Cut off in the middle.
        for end in ["a\x1b", "a\x1b[", "a\x1b[38;5", "a\x1b]0;tit", "a\x1b("] {
            assert_eq!(p(end), ["a"], "{end:?}");
        }
        let shows = |printed: &str, row: &str| shows(&texts(printed.as_bytes()), &[row.into()]);
        assert!(shows("a\x1b[1Cb \x1b[1mc\x1b[0m\r\nd", "❯ a b c"));
        assert!(!shows("a b", "a b c") && !shows("\x1b]0;a b c\x07", "a b c"));
        // A prompt has no word, and nothing at all is never printed.
        assert!(shows("\r\x1b[K> ", "> ") && !shows("\x07", "> ") && !shows("a", ""));
        assert_eq!(behind("Go? [y/n] yes", 4), "yes");
        assert_eq!(behind("Go? [y/n]", 4), "");
        assert_eq!(behind("  a", 0), "a");
    }

    /// What is kept of the output has a limit, and never begins inside a sequence.
    #[test]
    fn a_flood_after_an_answer_is_not_kept() {
        let now = Instant::now();
        let (ask, text) = examine(&Screen::default());
        let mut u = Used::new(Question::new(ask, text), now);
        u.on_type(now, b"1");
        for _ in 0..1000 {
            u.q.printed
                .add(&b"\x1b[38;5;123mword\x1b[0m\r\n".repeat(500));
        }
        assert!(u.q.printed.kept().len() <= 2 * KEPT && u.q.printed.more);
        u.q.printed.add(&vec![b'x'; 10 * KEPT]);
        assert_eq!(u.q.printed.new.len(), KEPT);
        for _ in 0..100 {
            u.on_type(now, "글".repeat(3000).as_bytes());
        }
        assert!(u.typed.len() <= TYPED && !u.q.printed.more && u.q.printed.new.is_empty());
    }

    /// Measurement (`--ignored --nocapture`, in release): what `attention.list` pays for a question while its
    /// program prints without a pause, and what the look after it costs. The pane is locked meanwhile.
    #[test]
    #[ignore]
    fn look_cost() {
        for (what, clocks) in [("a little", 10), ("a flood", 20_000)] {
            let mut p = Pane::new(200, 60);
            p.prints(&"I will look at it and then decide.\r\n".repeat(200));
            p.prints(&menu("make", 1));
            assert_eq!(p.settles(), Look::First);
            for i in 0..clocks {
                p.prints(&format!("\x1b7\x1b[50;1H{i} files of 20000\x1b8"));
            }
            let t = Instant::now();
            for _ in 0..100 {
                assert!(p.offered().is_some());
            }
            let list = t.elapsed() / 100;
            let t = Instant::now();
            assert_eq!(p.settles(), Look::Same);
            eprintln!("{what}: {list:?} in a list, {:?} for the look", t.elapsed());
        }
    }

    /// How a program draws its question once more.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Draws {
        /// `ESC [ 2 J` pushes the screen into the scrollback, and a higher one brings it back.
        Clearing,
        /// Up by as many rows as it has printed, and everything from there on is erased. A narrower screen has
        /// broken them into more rows, so the first ones stay, each time.
        Erasing,
        /// The same, but it breaks its rows itself, for the width it has at that time.
        Breaking,
        /// Like that, but as long as the size stays it prints only the rows that are different. Where the
        /// screen has no room for all of them it clears it.
        Changing,
        /// The other screen, which has no scrollback.
        Aside,
        /// There too, but each row is put in its place, below them one that counts on, and all of it twice in a row, also
        /// for each new size. What the screen has no room for is left out: the first rows.
        Placing,
        /// The same on the normal screen, below what was said before: it goes up by as many rows as it has printed, and
        /// prints them one below the other. As long as the size stays, only those that are different.
        Dropping,
        /// Everything is erased, also what is above the screen, and all that was said is printed again before the
        /// question. One row of that is cut off where the screen ends.
        Again,
    }

    const DRAWS: [Draws; 8] = [
        Draws::Clearing,
        Draws::Erasing,
        Draws::Breaking,
        Draws::Changing,
        Draws::Aside,
        Draws::Placing,
        Draws::Dropping,
        Draws::Again,
    ];

    /// Something that happens to a pane that asks.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Step {
        Size(u16, u16),
        /// The question is drawn again with this choice marked.
        Draw(u32),
        /// It gets longer or shorter, or is about something else.
        Other(usize),
        /// A clock below it goes on.
        Clock(u32),
        /// An arrow key.
        Steer,
        Answer,
        Look,
    }

    /// A program that asks, and what has come of it.
    struct Asking {
        p: Pane,
        draws: Draws,
        /// So much was said before.
        talk: usize,
        /// The rows of its last drawing, and the size it was for.
        rows: Vec<String>,
        size: (u16, u16),
        /// The question has this id, or had it until somebody answered.
        id: Option<String>,
        /// When somebody did.
        answered: Option<Instant>,
        /// Its choices were printed once more since.
        again: bool,
        /// Nobody can know how it begins: it can get another id when the program draws it again.
        unknown: bool,
        drawn: bool,
        /// The first time it was drawn on a low pane. So many letters of it were on the screen when somebody looked, and
        /// when the pane got another size.
        low: bool,
        shown: usize,
        passed: usize,
        /// The number in the last row.
        count: usize,
        marked: u32,
    }

    /// The question of the program, and others that are nearly the same.
    fn wording(n: usize, marked: u32) -> Vec<String> {
        let mark = |n| if n == marked { "❯" } else { " " };
        let command = "  make step1 and then put everything in its place";
        let title = "Bash command";
        let above: &[&str] = match n {
            0 => &[title, "", "  cd build", command],
            1 => &[title, "", command],
            2 => &[title, "", "  cd /", "  cd build", command],
            3 => &["Careful", title, "", "  cd build", command],
            4 => &[title, "", "  cd build", command, "  rm -rf step1"],
            _ => &[title, "", "  cd build", "  make install"],
        };
        let above = above.iter().chain(&["", "Do you want to proceed?"]);
        let choices = [format!("{} 1. Yes", mark(1)), format!("{} 2. No", mark(2))];
        above.map(|r| r.to_string()).chain(choices).collect()
    }

    impl Asking {
        /// `low`: the pane has no room for the question when it is asked.
        fn new(draws: Draws, talk: usize, low: bool) -> Asking {
            let mut a = Asking {
                p: Pane::new(80, if low { 5 } else { 24 }),
                draws,
                talk,
                rows: Vec::new(),
                size: (0, 0),
                id: None,
                answered: None,
                again: false,
                unknown: false,
                drawn: false,
                low,
                shown: 0,
                passed: 0,
                count: 0,
                marked: 1,
            };
            if draws != Draws::Again {
                a.p.prints(&a.said());
            }
            if matches!(draws, Draws::Aside | Draws::Placing) {
                a.p.prints("\x1b[?1049h");
            }
            a.asks(0, 1);
            a.p.settles();
            (a.id, a.drawn) = (a.p.id(), false);
            // Nothing is kept there, or what was said before stands right above it, where another size cuts it off in another
            // place.
            let above = matches!(draws, Draws::Clearing | Draws::Changing | Draws::Again);
            a.unknown = low && (draws == Draws::Aside || above && talk > 0);
            a.shown = letters(&a.rows.concat()).len();
            assert!(a.id.is_some());
            a
        }

        /// What was said before the question.
        fn said(&self) -> String {
            let read = "Read(crates/lb-server/src/ask.rs, crates/lb-server/src/attention.rs, docs/attention.md)";
            let cols = usize::from(self.p.term.cols());
            let read = match read.len() > cols {
                true => format!("{}…", &read[..cols - 1]),
                false => read.to_string(),
            };
            let said = "I will look at it and then decide what to do about the rest of it.\r\n\r\n";
            match self.talk {
                0 => String::new(),
                n => format!("{read}\r\n\r\n{}", said.repeat(n)),
            }
        }

        /// The rows as the program prints them.
        fn drawing(&self, n: usize, marked: u32) -> Vec<String> {
            let mut rows = self.whole(n, marked);
            if self.drops() {
                let room = usize::from(self.p.term.rows()) - 1;
                rows.drain(..rows.len().saturating_sub(room));
            }
            rows
        }

        /// Whether it leaves out the first rows where there is no room, and draws anew for each size.
        fn drops(&self) -> bool {
            matches!(self.draws, Draws::Placing | Draws::Dropping)
        }

        /// The same with those for which there is no room.
        fn whole(&self, n: usize, marked: u32) -> Vec<String> {
            let size = (self.p.term.cols(), self.p.term.rows());
            let itself = self.drops() || matches!(self.draws, Draws::Breaking | Draws::Changing);
            let mut rows = Vec::new();
            for row in wording(n, marked) {
                let mut rest = row.as_str();
                while itself && rest.chars().count() > usize::from(size.0) {
                    let end = rest.char_indices().nth(size.0.into()).unwrap().0;
                    // Behind the last space that is not its indentation.
                    let end = rest[2..end].rfind(' ').map_or(end, |i| i + 3);
                    rows.push(rest[..end].trim_end().to_string());
                    rest = &rest[end..];
                }
                rows.push(rest.to_string());
            }
            rows
        }

        fn asks(&mut self, n: usize, marked: u32) {
            let size = (self.p.term.cols(), self.p.term.rows());
            let rows = self.drawing(n, marked);
            let (up, all) = (self.rows.len(), rows.join("\r\n"));
            let high = rows.len().max(up) >= usize::from(size.1);
            let text = match self.draws {
                Draws::Clearing | Draws::Aside => format!("\x1b[H\x1b[2J{all}\r\n"),
                Draws::Again => format!("\x1b[H\x1b[2J\x1b[3J{}{all}\r\n", self.said()),
                Draws::Placing => {
                    let clear = if self.size == size { "" } else { "\x1b[2J" };
                    let mut out = clear.to_string();
                    for _ in 0..2 {
                        for (i, row) in rows.iter().enumerate() {
                            out += &format!("\x1b[{};1H{row}\x1b[K", i + 1);
                        }
                        self.count += 1;
                        out += "\x1b[J";
                        out += &format!("\x1b[{};1H{} tokens used\x1b[K", size.1, self.count);
                    }
                    out
                }
                Draws::Changing if high => format!("\x1b[H\x1b[2J{all}\r\n"),
                _ if up == 0 => format!("{all}\r\n"),
                Draws::Changing | Draws::Dropping if self.size == size => {
                    let mut out = format!("\r\x1b[{up}A");
                    for (i, row) in rows.iter().enumerate() {
                        if self.rows.get(i) != Some(row) {
                            out += &format!("\x1b[2K{row}");
                        }
                        out += "\r\n";
                    }
                    out + "\x1b[J"
                }
                _ => format!("\r\x1b[{up}A\x1b[J{all}\r\n"),
            };
            self.again |= last(&rows, 2).iter().all(|r| text.contains(r));
            self.drawn = true;
            // Rows that nobody has seen so far can belong to another question.
            self.unknown |= self.drops() && self.low && letters(&rows.concat()).len() > self.shown;
            (self.rows, self.size, self.marked) = (rows, size, marked);
            // Nothing says where the question begins below what was said before, so nobody knows whether the rows that come
            // back by themselves on a higher screen are the ones that were left out.
            self.unknown |= self.draws == Draws::Dropping && self.talk > 0 && self.leaves_out();
            self.p.prints(&text);
        }

        /// Whether the program leaves out some of what was there before, for want of room. Nobody can say then that it is
        /// the same.
        fn leaves_out(&self) -> bool {
            self.drops() && letters(&self.rows.concat()).len() < self.shown
        }

        /// The id of the question, whether it is offered or not, if that is as it has to be.
        fn stands(&mut self) -> Option<String> {
            let id = self.p.q.id().map(String::from);
            let good = match self.p.id() {
                // What nobody has seen can have been read all the same.
                None => self.leaves_out() || letters(&self.rows.concat()).len() < self.passed,
                offered => offered == id && !self.leaves_out(),
            };
            id.filter(|_| good)
        }

        /// Somebody looks, or the pane gets another size, for which the last screen is read as well.
        fn sees(&mut self) {
            self.shown = self.shown.max(letters(&self.rows.concat()).len());
        }

        /// Whether somebody who looks finds the question that stood there before.
        fn is_there(&mut self) -> bool {
            let id = self.stands();
            self.sees();
            // The rows that another size cuts off come back without the program.
            let drawn = std::mem::take(&mut self.drawn) || self.draws == Draws::Again;
            if id != self.id && drawn && std::mem::take(&mut self.unknown) {
                self.id = id.clone();
            }
            id.is_some() && id == self.id
        }

        /// What is wrong after this step.
        fn does(&mut self, step: Step) -> Option<String> {
            match step {
                Step::Size(cols, rows) => {
                    // If it can be another one, that is only known when somebody looks.
                    if !self.unknown {
                        self.sees();
                    }
                    self.passed = self.passed.max(letters(&self.rows.concat()).len());
                    self.p.resizes(cols, rows);
                    if self.drops() {
                        self.asks(0, self.marked);
                    }
                }
                Step::Draw(marked) => self.asks(0, marked),
                Step::Other(n) => {
                    self.asks(n, 1);
                    let same = self.rows == self.drawing(0, 1);
                    if same && !self.leaves_out() {
                        // Nobody has ever seen what is different.
                        return None;
                    }
                    if self.answered.is_some() && n == 3 {
                        // Only a row above it is new, which may be there because of the answer: nobody gets
                        // to answer it twice.
                        return None;
                    }
                    let old = self.p.id();
                    let mut found = self.p.settles();
                    if self.answered.is_some() && self.p.q.due(SETTLE).is_some() {
                        // Rows that are new in it can be what is said to the answer, for 2 s.
                        found = self.p.settles();
                    }
                    let new = self.p.id();
                    // What the program shows of it can be the end of the first one: then it is not offered either.
                    let less = self.rows.len() < self.whole(n, 1).len();
                    let good = old.is_none()
                        && match new {
                            None => less,
                            Some(_) => !same && new != self.id,
                        };
                    return (!good).then(|| format!("{found:?}, {old:?}, then {new:?}"));
                }
                // In the last row, if the program does not count there itself.
                Step::Clock(_) if self.draws == Draws::Placing => {}
                Step::Clock(t) => {
                    let clock = format!("\x1b7\x1b[999;1H12:00:{t:02}\x1b8");
                    self.p.prints(&clock);
                    // Without an empty row above it, it looks like a part of the question.
                    self.unknown |= self.leaves_out();
                }
                Step::Steer => self.p.q.on_steer(self.p.now),
                Step::Answer => {
                    self.p.settles();
                    self.is_there();
                    if !self.p.types("1") {
                        return Some("nothing to answer".into());
                    }
                    (self.answered, self.again) = (Some(self.p.now), false);
                }
                Step::Look => {
                    let found = self.p.settles();
                    let (id, due) = (self.stands(), self.p.q.due(SETTLE));
                    if self.answered.is_some() {
                        self.sees();
                    }
                    let good = match self.answered {
                        None => {
                            // Where it can be another one, it is offered like that.
                            let other = id != self.id;
                            let known = matches!(found, Look::Same | Look::Ready);
                            self.is_there() && (known || other)
                        }
                        // Drawn once more, it counts as asked again when the 2 s are over: not before, and not
                        // later, without another word from the program.
                        Some(key) if self.again && self.p.now >= key + REACTS => {
                            self.answered = None;
                            let old = std::mem::replace(&mut self.id, id);
                            found == Look::Next && self.id.is_some() && self.id != old
                        }
                        Some(key) => {
                            let next = self.again.then_some(key + REACTS);
                            found == Look::Same && self.p.q.answered() && due == next
                        }
                    };
                    return (!good).then(|| format!("{found:?}, {due:?}"));
                }
            }
            None
        }
    }

    /// What goes wrong with these steps, and how the screen looks then.
    fn goes_wrong(draws: Draws, talk: usize, low: bool, steps: &[Step]) -> Option<String> {
        let mut a = Asking::new(draws, talk, low);
        steps.iter().find_map(|step| {
            let wrong = a.does(*step)?;
            let screen = Screen::of(&a.p.term, None).rows.join("\n");
            Some(format!("{wrong}\n{screen}"))
        })
    }

    /// One of `n` numbers, always the same ones for a seed.
    fn chance(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut x = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        move |n| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) % n
        }
    }

    /// Many sequences of steps, always the same ones, for each kind of program. `last`: what comes at the
    /// end of each. What goes wrong is told with as few steps as it takes.
    fn try_all(answers: bool, low: bool, last: impl Fn(u64) -> Option<Step>) {
        const SIZES: [(u16, u16); 8] = [
            (80, 24),
            (40, 30),
            (39, 24),
            (120, 50),
            (30, 14),
            (80, 60),
            (100, 16),
            (40, 8),
        ];
        const TRIES: u64 = 40;
        let mut wrong = Vec::new();
        for (draws, seed) in DRAWS.iter().flat_map(|d| (0..TRIES).map(move |s| (*d, s))) {
            let mut some = chance(seed);
            let answer = answers.then(|| some(8));
            // Only a menu that nobody has answered has another choice marked.
            let marks = if answers { 1 } else { 2 };
            let mut steps = Vec::new();
            for i in 0..24 {
                if Some(i) == answer {
                    steps.push(Step::Answer);
                }
                steps.push(match some(8) {
                    0..3 => {
                        let (cols, rows) = SIZES[some(SIZES.len() as u64) as usize];
                        Step::Size(cols, rows)
                    }
                    3..6 => Step::Draw(1 + some(marks) as u32),
                    6 if marks > 1 => Step::Steer,
                    _ => Step::Clock(some(60) as u32),
                });
                if some(3) == 0 {
                    steps.push(Step::Look);
                }
            }
            // The second one is there to see that nothing is lost.
            steps.extend([Step::Look, Step::Look]);
            steps.extend(last(seed));
            let talk = if seed % 4 == 0 { 0 } else { 20 };
            if goes_wrong(draws, talk, low, &steps).is_none() {
                continue;
            }
            let mut i = 0;
            while i < steps.len() {
                let mut fewer = steps.clone();
                fewer.remove(i);
                if goes_wrong(draws, talk, low, &fewer).is_some() {
                    steps = fewer;
                } else {
                    i += 1;
                }
            }
            let what = goes_wrong(draws, talk, low, &steps).unwrap();
            wrong.push(format!("{draws:?}, {talk}, {low}: {steps:?}: {what}"));
        }
        wrong.sort_by_key(|w| (w.len(), w.clone()));
        wrong.dedup();
        let shown = wrong
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n");
        assert!(
            wrong.is_empty(),
            "{} go wrong, among them\n{shown}",
            wrong.len()
        );
    }

    #[test]
    fn drawn_again_at_any_size_it_is_the_same_question() {
        try_all(false, false, |_| None);
    }

    #[test]
    fn on_a_low_pane_as_well() {
        try_all(false, true, |_| None);
        try_all(true, true, |_| None);
    }

    #[test]
    fn at_any_size_it_is_answered_until_it_is_drawn_again() {
        try_all(true, false, |_| None);
    }

    /// The other side of it.
    #[test]
    fn another_question_is_another_one_at_any_size() {
        for (answers, low) in [(false, false), (true, false), (false, true), (true, true)] {
            try_all(answers, low, |seed| {
                Some(Step::Other(1 + seed as usize % 5))
            });
        }
    }

    /// Found among many more sequences than the tests above have time for.
    #[test]
    fn these_went_wrong_once() {
        use Draws::{Aside, Breaking, Changing, Clearing, Erasing, Placing};
        use Step::{Answer, Clock, Draw, Look, Other, Size};
        let high: &[(Draws, usize, &[Step])] = &[
            (
                Clearing,
                20,
                &[
                    Size(100, 16),
                    Size(40, 30),
                    Look,
                    Size(30, 14),
                    Size(40, 30),
                    Clock(39),
                    Look,
                ],
            ),
            (
                Clearing,
                20,
                &[
                    Size(100, 16),
                    Size(40, 30),
                    Look,
                    Size(80, 60),
                    Clock(7),
                    Look,
                ],
            ),
            (
                Clearing,
                20,
                &[
                    Size(100, 16),
                    Size(40, 30),
                    Answer,
                    Size(80, 60),
                    Clock(7),
                    Look,
                ],
            ),
            (Changing, 20, &[Size(80, 24), Other(1)]),
            (Changing, 20, &[Size(80, 24), Draw(2), Look]),
            // The program leaves out other rows than before, or brings back what it had left out.
            (Placing, 0, &[Size(40, 8), Other(1)]),
            (Placing, 0, &[Size(40, 8), Look, Other(1)]),
            (Placing, 20, &[Size(40, 8), Look, Look, Size(100, 16), Look]),
            // A row went off the top, and came back when the screen got higher.
            (
                Breaking,
                0,
                &[Size(40, 8), Draw(2), Size(30, 14), Look, Other(3)],
            ),
            (
                Erasing,
                0,
                &[
                    Size(40, 8),
                    Draw(2),
                    Size(120, 50),
                    Size(30, 14),
                    Look,
                    Other(3),
                ],
            ),
        ];
        let low: &[(Draws, usize, &[Step])] = &[
            // Something of the talk, or of the question itself, stood above it when it was not known where it begins.
            (
                Erasing,
                0,
                &[Size(30, 14), Look, Size(40, 30), Look, Draw(1), Look],
            ),
            (
                Erasing,
                0,
                &[
                    Size(30, 14),
                    Look,
                    Size(120, 50),
                    Look,
                    Size(40, 8),
                    Draw(2),
                    Look,
                ],
            ),
            (
                Breaking,
                0,
                &[
                    Size(40, 30),
                    Look,
                    Size(40, 8),
                    Size(40, 30),
                    Look,
                    Draw(1),
                    Look,
                ],
            ),
            (
                Erasing,
                20,
                &[Size(39, 24), Look, Size(40, 30), Clock(55), Look],
            ),
            (
                Clearing,
                20,
                &[
                    Size(120, 50),
                    Look,
                    Draw(1),
                    Look,
                    Size(30, 14),
                    Size(40, 30),
                    Look,
                    Draw(1),
                    Look,
                ],
            ),
            // Drawn for two sizes before anybody looked.
            (
                Changing,
                20,
                &[
                    Size(120, 50),
                    Look,
                    Size(40, 8),
                    Draw(2),
                    Size(80, 60),
                    Draw(1),
                    Look,
                    Size(30, 14),
                    Draw(2),
                    Look,
                ],
            ),
            (Aside, 20, &[Draw(1), Size(80, 60), Look, Draw(1), Look]),
            (Aside, 0, &[Draw(2), Size(120, 50), Look, Draw(2), Look]),
            (
                Aside,
                20,
                &[Size(120, 50), Draw(1), Size(39, 24), Answer, Draw(1), Look],
            ),
            (Erasing, 0, &[Size(30, 14), Look, Draw(2), Look]),
            (Erasing, 0, &[Size(39, 24), Draw(2), Look, Draw(1), Look]),
            (Breaking, 0, &[Size(30, 14), Look, Draw(2), Look]),
            (
                Changing,
                20,
                &[
                    Draw(1),
                    Size(80, 60),
                    Draw(1),
                    Look,
                    Size(39, 24),
                    Draw(1),
                    Look,
                ],
            ),
            (Clearing, 20, &[Size(30, 14), Draw(1), Look]),
        ];
        for (steps, low) in [(high, false), (low, true)] {
            for (draws, talk, steps) in steps {
                let wrong = goes_wrong(*draws, *talk, low, steps);
                assert_eq!(wrong, None, "{draws:?}, {talk}, {low}: {steps:?}");
            }
        }
    }

    /// Where nobody knows how the question begins, the program can take it for less than it looked like.
    #[test]
    fn the_end_of_it_alone_is_another_question() {
        let own = "Do you want to proceed?\r\n❯ 1. Yes\r\n  2. No\r\n";
        let asked = || {
            let mut p = Pane::new(80, 24);
            p.prints(&format!(
                "I will look at it.\r\n\r\nBash command\r\n\r\n  make\r\n\r\n{own}"
            ));
            assert_eq!(p.settles(), Look::First);
            let id = p.id();
            (p, id)
        };
        let (mut p, id) = asked();
        p.prints(&format!("\x1b[H\x1b[2J{own}"));
        assert_eq!(p.offered(), None);
        assert_eq!(p.settles(), Look::Next);
        assert!(p.id().is_some() && p.id() != id);
        // For another size it does not print again what it had said before. Nobody knows whether that was part of it, so it is
        // another one, once. Then it is known where it begins.
        for low in [false, true] {
            let (mut p, first) = asked();
            let all = format!("\x1b[H\x1b[2JBash command\r\n\r\n  make\r\n\r\n{own}");
            p.resizes(100, 30);
            p.prints(&all);
            assert_eq!(p.settles(), Look::Next);
            let id = p.id();
            assert!(id.is_some() && id != first);
            p.resizes(90, 28);
            p.prints(&all);
            assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
            if low {
                // There is no room for the rest, so nobody can know.
                p.resizes(80, 5);
                p.prints(&format!("\x1b[H\x1b[2J{own}"));
                assert_eq!((p.settles(), p.offered()), (Look::Ready, None));
                assert!(p.q.low());
            }
            p.resizes(80, 24);
            p.prints(&format!("\x1b[H\x1b[2J{own}"));
            assert_eq!(p.settles(), Look::Next, "{low}");
            assert!(p.id().is_some() && p.id() != id);
        }
    }

    /// How a program draws its question where it leaves out the rows for which its pane has no room.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Leaves {
        /// Each row is put in its place on the other screen.
        Placed,
        /// There too, below two rows that are always there.
        Titled,
        /// There too, one row below the other.
        Fed,
        /// The same on the normal screen, and all of that is its own.
        Printed,
        /// At the end of the normal screen, below what was said before.
        Below,
    }

    const LEAVES: [Leaves; 5] = [
        Leaves::Placed,
        Leaves::Titled,
        Leaves::Fed,
        Leaves::Printed,
        Leaves::Below,
    ];

    const COMMAND: [&str; 3] = ["Bash command", "", "  make"];

    /// The question about this command as the program draws it for the size that the pane has.
    fn leaving(p: &Pane, how: Leaves, about: &[&str], own: &[&str]) -> String {
        let height = usize::from(p.term.rows());
        let title = if how == Leaves::Titled { 2 } else { 0 };
        let mut rows: Vec<&str> = [about, &["", "Do you want to proceed?"], own].concat();
        rows.drain(..rows.len().saturating_sub(height - 1 - title));
        let first = match how {
            Leaves::Below => height - rows.len(),
            _ => 1 + title,
        };
        let line = |(i, row): (usize, &&str)| match how {
            Leaves::Fed | Leaves::Printed => format!("{row}\x1b[K\r\n"),
            _ => format!("\x1b[{};1H{row}\x1b[K", first + i),
        };
        let rows: String = rows.iter().enumerate().map(line).collect();
        match how {
            Leaves::Printed => format!("\x1b[H\x1b[J{rows}\x1b[{height};1H1 token"),
            Leaves::Below => {
                // It erases all of its last drawing.
                let top = height.saturating_sub(COMMAND.len() + 2 + own.len()).max(1);
                format!("\x1b[{top};1H\x1b[J{rows}\x1b[{height};1H1 token")
            }
            Leaves::Titled => {
                format!(
                    "\x1b[2J\x1b[1;1HAll that was said\x1b[2;1HIn 3 files{rows}\x1b[{height};1H1 token"
                )
            }
            _ => format!("\x1b[2J\x1b[H{rows}\x1b[{height};1H1 token"),
        }
    }

    fn asking_there(how: Leaves, own: &[&str]) -> (Pane, Ask) {
        let mut p = Pane::new(80, 24);
        match how {
            Leaves::Below | Leaves::Printed => {
                p.prints(&"It was said before.\r\n".repeat(40));
            }
            _ => p.prints("\x1b[?1049h"),
        }
        p.prints(&leaving(&p, how, &COMMAND, own));
        assert_eq!(p.settles(), Look::First, "{how:?}");
        let ask = p.offered().unwrap();
        for rows in [22, 24] {
            // Then it is known how it begins, also below what was said before.
            p.resizes(80, rows);
            p.prints(&leaving(&p, how, &COMMAND, own));
            assert_eq!(
                (p.settles(), p.id()),
                (Look::Same, Some(ask.id.clone())),
                "{how:?}"
            );
        }
        (p, ask)
    }

    /// Nothing says that the next question is another one if the program leaves out where it is. So there is none to
    /// answer until there is room for it.
    #[test]
    fn what_a_program_leaves_out_is_not_offered() {
        let own = ["❯ 1. Yes", "  2. No"];
        for how in LEAVES {
            for rows in [2, 3, 4, 5, 7] {
                if how == Leaves::Titled && rows < 4 {
                    continue; // There is no room for any of it.
                }
                // The program takes the first one back in between, and asks something else. Or it does not.
                for (other, says) in [
                    (false, ""),
                    (true, ""),
                    (false, "Running make"),
                    (true, "Running make"),
                ] {
                    let what = format!("{how:?} {rows} {other} {says:?}");
                    let (mut p, first) = asking_there(how, &own);
                    p.resizes(80, rows);
                    // The program has not drawn anything since, so it is the same.
                    assert_eq!(
                        (p.settles(), p.id()),
                        (Look::Same, Some(first.id.clone())),
                        "{what}"
                    );
                    p.prints(&leaving(&p, how, &COMMAND, &own));
                    assert_eq!(p.offered(), None, "{what}");
                    assert_eq!(
                        p.settles(),
                        Look::Ready,
                        "{what}: whoever has it on is told"
                    );
                    assert!(p.offered().is_none() && p.q.low() && p.q.stands(), "{what}");
                    for _ in 0..2 {
                        p.prints(&leaving(&p, how, &COMMAND, &own));
                        assert_eq!((p.settles(), p.offered()), (Look::Same, None), "{what}");
                    }
                    if !says.is_empty() {
                        p.prints(&format!("\x1b[2J\x1b[H{says}"));
                    }
                    let command = if other {
                        ["Bash command", "", "  rm"]
                    } else {
                        COMMAND
                    };
                    p.prints(&leaving(&p, how, &command, &own));
                    p.settles();
                    if other && (rows == 7 && how != Leaves::Titled) {
                        // There is room for the row that is different, so it is another one, as far as the pane shows it.
                        let now = p.offered().unwrap_or_else(|| panic!("{what}"));
                        assert_ne!(now.id, first.id, "{what}: {now:?}");
                        assert!(now.lines.join("\n").contains(command[2]), "{what}: {now:?}");
                        continue;
                    }
                    assert!(p.offered().is_none() && p.q.low(), "{what}");
                    // Somebody makes the pane higher.
                    p.resizes(80, 24);
                    p.settles();
                    assert_eq!(p.offered(), None, "{what}: what comes back there is old");
                    p.prints(&leaving(&p, how, &command, &own));
                    assert_ne!(
                        p.settles(),
                        Look::Same,
                        "{what}: whoever waits for it is told"
                    );
                    let now = p.offered().unwrap_or_else(|| panic!("{what}"));
                    assert!(now.lines.join("\n").contains(command[2]), "{what}: {now:?}");
                    let same = !other && says.is_empty();
                    assert_eq!(now.id == first.id, same, "{what}");
                    assert!(!p.q.low() && now.choices.len() == 2, "{what}");
                }
            }
        }
    }

    /// Nor is it where nothing shows how the question begins. What is missing can be what was said before, or its first rows.
    #[test]
    fn what_can_be_left_out_is_not_offered() {
        let own = ["❯ 1. Yes", "  2. No"];
        for how in [Leaves::Printed, Leaves::Below] {
            for rows in [4, 5] {
                let what = format!("{how:?} {rows}");
                let mut p = Pane::new(80, 24);
                p.prints(&"It was said before.\r\n".repeat(40));
                p.prints(&leaving(&p, how, &COMMAND, &own));
                assert_eq!(p.settles(), Look::First, "{what}");
                let first = p.id();
                p.resizes(80, rows);
                let other = ["Bash command", "", "  rm"];
                for about in [COMMAND, other] {
                    p.prints(&leaving(&p, how, &about, &own));
                    p.settles();
                    assert!(p.offered().is_none() && p.q.low(), "{what}");
                }
                p.resizes(80, 24);
                p.settles();
                assert_eq!(p.offered(), None, "{what}");
                p.prints(&leaving(&p, how, &other, &own));
                p.settles();
                let now = p.offered().unwrap_or_else(|| panic!("{what}"));
                assert!(Some(&now.id) != first.as_ref(), "{what}");
                assert!(now.lines.join("\n").contains("rm"), "{what}: {now:?}");
            }
        }
    }

    /// What was said before comes back by itself on a higher pane, with rows of the question. If nobody has seen how that
    /// begins, nobody can say which of them the program has drawn, so it comes back with another id. Its words are the same.
    #[test]
    fn what_comes_back_by_itself_was_not_drawn() {
        let own = ["❯ 1. Yes", "  2. No"];
        let mut p = Pane::new(80, 24);
        p.prints(&"It was said before.\r\n".repeat(40));
        p.prints(&leaving(&p, Leaves::Below, &COMMAND, &own));
        assert_eq!(p.settles(), Look::First);
        let first = p.offered().unwrap();
        p.resizes(80, 5);
        p.prints(&leaving(&p, Leaves::Below, &COMMAND, &own));
        assert_eq!((p.settles(), p.offered()), (Look::Ready, None));
        p.resizes(80, 24);
        assert_eq!((p.settles(), p.offered()), (Look::Same, None));
        p.prints(&leaving(&p, Leaves::Below, &COMMAND, &own));
        assert_ne!(p.settles(), Look::Same);
        let now = p.offered().unwrap();
        assert_ne!(now.id, first.id);
        assert_eq!((now.wording, now.lines), (first.wording, first.lines));
        // From then on it is known.
        p.resizes(80, 5);
        p.prints(&leaving(&p, Leaves::Below, &COMMAND, &own));
        assert_eq!((p.settles(), p.offered()), (Look::Ready, None));
        p.resizes(80, 24);
        p.prints(&leaving(&p, Leaves::Below, &COMMAND, &own));
        assert_eq!((p.settles(), p.id()), (Look::Ready, Some(now.id)));
    }

    /// What was left of it on a low pane is another question where there is room.
    #[test]
    fn what_was_left_of_it_is_not_how_it_is_drawn() {
        let own = ["❯ 1. Yes", "  2. No"];
        for how in LEAVES {
            for seen in [false, true] {
                let what = format!("{how:?} {seen}");
                let (mut p, first) = asking_there(how, &own);
                p.resizes(80, 5);
                p.prints(&leaving(&p, how, &COMMAND, &own));
                assert_eq!((p.settles(), p.offered()), (Look::Ready, None), "{what}");
                p.resizes(80, 24);
                if seen {
                    p.prints(&leaving(&p, how, &COMMAND, &own));
                    assert_eq!(p.settles(), Look::Ready, "{what}");
                    assert_eq!(p.id().as_ref(), Some(&first.id), "{what}");
                }
                let last = p.id();
                p.prints(&leaving(&p, how, &[], &own));
                p.settles();
                let now = p.offered().unwrap_or_else(|| panic!("{what}"));
                assert!(now.id != first.id && Some(now.id) != last, "{what}");
            }
        }
    }

    /// The same after a key at the pane, and while the mark moves in a menu where Enter takes what is marked.
    #[test]
    fn nor_is_the_next_one_after_a_key() {
        let (one, two) = (["❯ Yes", "  No"], ["  Yes", "❯ No"]);
        for how in LEAVES {
            let (mut p, first) = asking_there(how, &one);
            p.resizes(80, 5);
            p.prints(&leaving(&p, how, &COMMAND, &one));
            assert_eq!((p.settles(), p.offered()), (Look::Ready, None), "{how:?}");
            for own in [two, one, two] {
                p.q.on_steer(p.now);
                p.prints(&leaving(&p, how, &COMMAND, &own));
                assert_eq!((p.settles(), p.offered()), (Look::Same, None), "{how:?}");
            }
            assert!(p.types("\r"), "{how:?}: a key is for what stands there");
            assert!(p.q.answered());
            // It asks again, and nobody knows what.
            p.prints(&leaving(&p, how, &["Bash command", "", "  rm"], &one));
            for _ in 0..3 {
                p.settles();
                assert_eq!(p.offered(), None, "{how:?}");
            }
            assert!(
                p.q.low(),
                "{how:?}: 2 s after the key it is a question like any other"
            );
            p.resizes(80, 24);
            p.prints(&leaving(&p, how, &["Bash command", "", "  rm"], &one));
            p.settles();
            let now = p.offered().unwrap();
            assert!(
                now.id != first.id && now.lines.join("\n").contains("rm"),
                "{how:?}: {now:?}"
            );
        }
    }

    /// What is far above it is not part of a question, nor is what the program has not drawn itself.
    #[test]
    fn a_question_that_a_lower_pane_shows_is_offered() {
        let own = ["❯ 1. Yes", "  2. No"];
        let long: Vec<String> = (0..40)
            .map(|i| format!("It was said before: {i}."))
            .collect();
        let talk: Vec<&str> = long.iter().map(String::as_str).chain(COMMAND).collect();
        let mut p = Pane::new(80, 40);
        p.prints("\x1b[?1049h");
        p.prints(&leaving(&p, Leaves::Placed, &talk, &own));
        assert_eq!(p.settles(), Look::First);
        let id = p.id();
        for rows in [30, 22, 18, 22, 40] {
            p.resizes(80, rows);
            for _ in 0..2 {
                p.prints(&leaving(&p, Leaves::Placed, &talk, &own));
                assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()), "{rows}");
            }
        }
        // All that this one draws is there.
        let (mut p, first) = asking_there(Leaves::Below, &own);
        for rows in [16, 12, 9, 24] {
            p.resizes(80, rows);
            for _ in 0..2 {
                p.prints(&leaving(&p, Leaves::Below, &COMMAND, &own));
                assert_eq!(
                    (p.settles(), p.id()),
                    (Look::Same, Some(first.id.clone())),
                    "{rows}"
                );
            }
        }
        // It would have had room for more, so what it shows is all of it, and another one.
        for how in [Leaves::Placed, Leaves::Titled, Leaves::Fed] {
            let (mut p, first) = asking_there(how, &own);
            p.resizes(80, 14);
            p.prints(&leaving(&p, how, &[], &own));
            p.settles();
            assert!(p.id().is_some() && p.id() != Some(first.id), "{how:?}");
        }
    }

    /// The program goes up and draws again for another size, and asks something else in the same moment: what is only the end of
    /// the last question. What was said before stands right above that then, and not what was asked.
    #[test]
    fn the_end_of_it_below_what_was_said_is_another_question() {
        let own = "Do you want to proceed?\r\n❯ 1. Yes\r\n  2. No\r\n";
        let q = format!(
            "Bash command\r\n\r\n  make step1 and then put everything in its place\r\n\r\n{own}"
        );
        for (cols, rows) in [(80, 20), (80, 40), (120, 24), (40, 24), (30, 20)] {
            for (next, same) in [(q.as_str(), true), (own, false)] {
                let what = format!("{cols}x{rows} {same}");
                let mut p = Pane::new(80, 24);
                p.prints(&format!("{}\r\n{q}", "It was said before.\r\n".repeat(40)));
                assert_eq!(p.settles(), Look::First);
                let first = p.id();
                p.resizes(cols, rows);
                // It goes up as many rows as it has printed, and a narrower pane has more of them.
                p.prints(&format!("\x1b[7A\x1b[J{next}"));
                let found = p.settles();
                assert!(p.id().is_some(), "{what}");
                assert_eq!(p.id() == first, same, "{what}: {found:?}");
            }
        }
    }

    /// A pane that has just as many rows as the question. What was said before has gone off then, and nobody knows whether
    /// something of the question has. With room to spare it comes back, as another one. Then it is known how it begins, and
    /// a low pane takes nothing from it.
    #[test]
    fn a_pane_that_is_just_high_enough_loses_nothing() {
        let rows = [
            "Bash command",
            "",
            "  make",
            "",
            "Do you want to proceed?",
            "❯ 1. Yes",
            "  2. No",
        ];
        let q = rows.join("\r\n") + "\r\n";
        for clear in ["\x1b[7A\x1b[J", "\x1b[H\x1b[2J"] {
            let mut p = Pane::new(80, 24);
            p.prints(&format!("{}\r\n{q}", "It was said before.\r\n".repeat(40)));
            assert_eq!(p.settles(), Look::First);
            let first = p.id();
            p.resizes(80, 8);
            p.prints(&format!("{clear}{q}"));
            assert_eq!((p.settles(), p.offered()), (Look::Ready, None), "{clear:?}");
            p.resizes(80, 24);
            p.prints(&format!("{clear}{q}"));
            assert_ne!(p.settles(), Look::Same, "{clear:?}");
            let second = p.id();
            assert!(second.is_some() && second != first, "{clear:?}");
            for size in [8, 24, 9, 8] {
                p.resizes(80, size);
                p.prints(&format!("{clear}{q}"));
                assert_eq!(
                    (p.settles(), p.id()),
                    (Look::Same, second.clone()),
                    "{clear:?} {size}"
                );
            }
        }
    }

    /// A smaller size cuts off what stands on the other screen, and the program moves nothing but the mark.
    #[test]
    fn a_mark_that_moves_alone_is_seen_where_rows_are_cut_off() {
        for (yes, no) in [("Yes", "No"), ("1. Yes", "2. No")] {
            for moves in [false, true] {
                let mut p = Pane::new(80, 24);
                p.prints(&format!(
                    "\x1b[?1049h\x1b[2J\x1b[HBash command\r\n\r\n  make\r\n\r\nDo you want to proceed?\r\n❯ {yes}\r\n  {no}\r\n"
                ));
                assert_eq!(p.settles(), Look::First);
                let first = p.offered().unwrap();
                p.resizes(80, 6);
                if moves {
                    p.prints("\x1b[4;1H \x1b[5;1H❯\x1b[6;1H");
                }
                p.settles();
                let (now, digits) = (p.offered().unwrap(), yes.starts_with('1'));
                assert_eq!(
                    now.id != first.id,
                    moves && !digits,
                    "{yes} {moves}: {now:?}"
                );
                let marked = now.lines.iter().find(|l| l.contains('❯')).unwrap();
                assert!(
                    digits || marked.contains(if moves { no } else { yes }),
                    "{now:?}"
                );
            }
        }
    }

    /// Enter takes what is marked, also where the pane is too low to show what the question is about.
    #[test]
    fn a_mark_that_moves_on_a_low_pane_is_another_id() {
        let list = |marked| {
            let own = choices(["Yes", "No"], marked, false);
            own.replace("Do you", "Bash command\r\n\r\n  make\r\n\r\nDo you")
        };
        for (rows, aside) in low() {
            let mut p = asking_low(&list(1), rows, aside);
            // Now it is known how it is drawn.
            p.prints(&list(1));
            p.settles();
            for marked in [2, 1, 2] {
                let before = p.offered().unwrap();
                p.q.on_steer(p.now);
                p.prints(&list(marked));
                assert_eq!(p.offered(), None, "{rows} {aside}");
                p.settles();
                let now = p.offered().unwrap();
                assert_ne!(now.id, before.id, "{rows} {aside} {marked}");
                let row = now.lines.iter().find(|l| l.contains('❯')).unwrap();
                assert!(row.contains(["Yes", "No"][marked - 1]), "{now:?}");
            }
        }
    }

    /// A program in a program: the outer one keeps its first row, and all others go up below that (`ESC [ 2 ; 5 r`).
    /// Nothing is kept of what goes off there either.
    #[test]
    fn a_question_can_go_off_below_a_row_that_stays() {
        let inner = |command: &str| {
            let rows = ["Bash command", "", command, "  and then test", ""];
            let own = ["Do you want to proceed?", "❯ 1. Yes", "  2. No"];
            let rows = rows.iter().chain(&own);
            let rows: String = rows.map(|r| format!("\x1b[5;1H\n{r}")).collect();
            format!("\x1b[2;5r{rows}\x1b[r\x1b[5;9H")
        };
        let mut p = Pane::new(60, 5);
        p.prints("\x1b[?1049h\x1b[H\x1b[2J0:make  1:sh*  12:00");
        p.prints(&inner("  make"));
        assert_eq!(p.settles(), Look::First);
        let rows = Screen::of(&p.term, None).rows;
        assert!(rows[0].starts_with("0:make") && rows[1].is_empty());
        // Nobody has seen how it begins. From then on it is known.
        p.prints(&inner("  make"));
        p.settles();
        let id = p.id();
        assert!(id.is_some());
        for _ in 0..3 {
            p.prints(&inner("  make"));
            assert_eq!((p.settles(), p.id()), (Look::Same, id.clone()));
        }
        p.prints(&inner("  make install"));
        assert_eq!(p.offered(), None);
        p.settles();
        assert!(p.id().is_some() && p.id() != id);
    }

    /// Whatever a program prints, on a screen of any size, whenever somebody looks, types or answers.
    #[test]
    fn no_output_breaks_it() {
        const TRIES: u64 = 400;
        const PARTS: [&str; 40] = [
            "\r\n",
            "\r",
            "\t",
            " ",
            "\x07",
            "\x1b[H",
            "\x1b[2J",
            "\x1b[J",
            "\x1b[1J",
            "\x1b[K",
            "\x1b[3A",
            "\x1b[2B",
            "\x1b[9;1H",
            "\x1b[999;999H",
            "\x1b[2L",
            "\x1b[2M",
            "\x1b[3P",
            "\x1b[2;4r",
            "\x1b[r",
            "\x1bM",
            "\x1b[?1049h",
            "\x1b[?1049l",
            "\x1b[3J",
            "\x1bc",
            "\x1b[38;5",
            "\x1b(0lqqk\x1b(B",
            "❯ 1. Yes",
            "  2. No",
            "│ ❯ 1. 예, 모두 │",
            "╭──────────╮",
            "╰──────────╯",
            "─────────────────────────",
            "Do you want to proceed?",
            "Continue? [y/N] ",
            "Password: ",
            "make step1 and then put everything in its place",
            "이 명령을 실행하면 모두 지워집니다",
            "e\u{301}👩\u{200d}👧 ",
            "✻ Thinking… (12s)",
            "12:00:01",
        ];
        for seed in 0..TRIES {
            let mut some = chance(seed);
            let mut p = Pane::new(2 + some(60) as u16, 1 + some(20) as u16);
            for _ in 0..120 {
                match some(12) {
                    0 => p.resizes(2 + some(60) as u16, 1 + some(20) as u16),
                    1 => _ = p.settles(),
                    2 => _ = p.offered(),
                    3 if some(3) == 0 => _ = p.types(["1", "y\r", "\x03", ""][some(4) as usize]),
                    4 if some(3) == 0 => p.q.on_steer(p.now),
                    5 if some(9) == 0 => p.q.away(),
                    6 => {
                        let text = menu(PARTS[some(40) as usize], 1 + some(2) as u32);
                        p.prints(&text);
                    }
                    _ => p.prints(PARTS[some(40) as usize]),
                }
            }
            // It still works then.
            p.prints("\x1bc");
            p.resizes(60, 20);
            p.settles();
            p.prints(&menu("something else at last", 1));
            p.settles();
            let ask = p.offered().unwrap_or_else(|| panic!("{seed}"));
            assert_eq!(ask.choices.len(), 2, "{seed}");
        }
    }
}
