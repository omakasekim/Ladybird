//! Attaching panes, and those whose server is on another computer: which of their lines are here, and
//! when the others come.
//!
//! A pane on this computer comes with its scrollback, up to [`MOST_LINES`] lines of it. Over a slow
//! link that would take many seconds, and most of it nobody looks at. So, from a server that numbers
//! its lines (`conn.binary` with `lines`; an older one sends everything, as it always did):
//!
//! - A pane starts with its screen and a few lines ([`FEW_LINES`]). The ones above follow in small
//!   parts while nothing else happens, until there are enough for somebody who scrolls up, and in
//!   larger ones when somebody does, searches, or does something that needs them (term/far.rs
//!   decides, [`App::lines_tick`] asks, [`App::older_came`] gets them).
//! - The view of a pane that is not on screen any more stays as it was ([`Lines::parked`]). When it is
//!   shown again it is there at once, and the server sends only what is new: the request says which
//!   lines are here ([`Held`]). The panes on screen when the connection breaks come back the same way.
//! - A server that had to leave out output sends the screen anew. While somebody reads further up,
//!   that waits ([`Next`]): what they read stays where it is. The server hears nothing of it until
//!   they are back at the end, and so it sends little more.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use base64::Engine as _;
use lb_proto::RpcError;
use lb_proto::model::Pane;
use lb_term::{Block, Held, Place, Same, Terminal};
use serde_json::{Value, json};

use super::{App, LOCAL, PaneKey, Pending};
use crate::model::ContextWhat;
use crate::net::{self, FEW_LINES};
use crate::term::PaneView;
use crate::term::far::{Due, Join, Look, Next};
use crate::term::pane_term::{Above, Fresh, Older};

/// So many panes that are not on screen are kept.
const PARKED: usize = 24;
/// What a pane that was here before gets of what it printed since then, at most: lines, and bytes on
/// the way. More when somebody reads further up in it, for then the lines have to join.
const AGAIN: (usize, usize) = (500, 8 << 10);
const READING: (usize, usize) = (5000, 48 << 10);
/// Lines asked for at once, at most: also of a pane on this computer, where a very long scrollback
/// follows when it is needed.
const MOST_LINES: usize = 20_000;
/// Command blocks asked for after a pane started anew. Those before come with their lines.
const BLOCKS: usize = 100;

#[derive(Default)]
pub(crate) struct Lines {
    /// By server: whether it numbers its lines. It stays when the connection breaks, as the guess
    /// for the next one.
    numbered: HashMap<String, bool>,
    /// Lines that are here before the answer they belong to, by its request.
    came: HashMap<u64, net::Lines>,
    /// Views of panes that are not on screen, the one hidden last at the end.
    parked: Vec<(PaneKey, PaneView)>,
    /// What waits for lines from further up.
    then: Option<Then>,
    /// When there may be something to ask for.
    pub at: Option<Instant>,
}

/// Something to be done when the lines of a pane from `line` on are here.
struct Then {
    key: PaneKey,
    line: i64,
    what: What,
}

#[derive(Clone)]
pub(crate) enum What {
    Action(String, Value),
    Context(ContextWhat, Option<PaneKey>),
}

/// A `pane.attach` on its way.
pub(crate) struct Attach {
    key: PaneKey,
    /// What it said is here.
    held: Option<Held>,
}

fn far(server: &str) -> bool {
    server != LOCAL
}

fn blocks_of(v: &Value) -> Vec<Block> {
    let list = v.get("blocks").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|b| serde_json::from_value(b.clone()).ok())
        .collect()
}

/// Which lines of a view are right above those of `new`, the same pane a little later. The server says
/// nothing about that: the lines have the same numbers, and the first ones of `new` have to be here.
fn joins(view: &PaneView, new: &mut Terminal, oldest: i64) -> Option<Join> {
    let mut old = view.term.lock();
    let first = new.first_stored_line();
    // They end above the screen: what was on it may have changed.
    let end = old.top_line();
    let same = Same {
        first: (old.first_stored_line() - view.line_delta).max(oldest),
        end: end - view.line_delta,
        skip: 0,
    };
    let place = new.place();
    let here = Place {
        line: place.line + view.line_delta,
        ..place
    };
    let fits = same.first < first && first <= same.end && old.has_place(&here);
    fits.then_some(Join { same, end })
}

impl App {
    /// A new connection: nothing comes for the panes until they are attached again.
    pub(super) fn lines_connected(&mut self, server: &str) {
        self.lines_disconnected(server);
        self.lines.came.retain(|_, l| l.server != server);
        // An older server knows `deflate` too, but what it sends then this window does not read.
        let known = self.lines.numbered.get(server) == Some(&true);
        let params = json!({ "lines": true, "deflate": far(server) && known });
        let id = self.net.call(server, "conn.binary", params);
        self.calls.insert(id, Pending::Binary);
    }

    pub(super) fn lines_disconnected(&mut self, server: &str) {
        for (k, v) in self.panes.iter_mut() {
            if k.0 == server {
                v.cut_off();
            }
        }
        self.attaching.retain(|k| k.0 != server);
    }

    /// Takes the answers to what is asked for here; gives back all others, and what has to be said.
    pub(super) fn lines_answer(
        &mut self,
        server: &str,
        id: u64,
        pending: Pending,
        result: Result<Value, RpcError>,
    ) -> Option<(Pending, Result<Value, RpcError>)> {
        let came = self.lines.came.remove(&id);
        match (pending, result) {
            (Pending::Binary, Ok(v)) => self.lines_known(server, &v),
            (Pending::Binary, Err(e)) if e.message != "offline" => {
                self.lines_known(server, &Value::Null);
            }
            (Pending::Attach(a), Ok(v)) => self.attached(a, &v, came),
            (Pending::Attach(a), Err(e)) => {
                self.attaching.remove(&a.key);
                // The pane ended while there was no connection: the server's state says so too.
                let known = self.panes.contains_key(&a.key);
                if !known || e.code != lb_proto::ErrorCode::NotFound {
                    return Some((Pending::Attach(a), Err(e)));
                }
            }
            (Pending::Older(k), r) => self.older_came(&k, id, r.ok().as_ref(), came),
            (Pending::Blocks(k), Ok(v)) => self.blocks_came(&k, &v),
            (Pending::Binary | Pending::Blocks(_), Err(_)) => {}
            other => return Some(other),
        }
        None
    }

    /// What the server can do.
    fn lines_known(&mut self, server: &str, v: &Value) {
        let on = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
        let numbered = on("lines");
        let before = self.lines.numbered.insert(server.to_owned(), numbered);
        let mut deflate = None;
        if numbered && far(server) && !on("deflate") {
            deflate = Some(true);
        }
        if before == Some(true) && !numbered {
            // Another program than before the connection broke, and some panes are attached as if it
            // were the same.
            let wrong = |p: &Pending| matches!(p, Pending::Attach(a) if a.key.0 == server);
            self.calls.retain(|_, p| !wrong(p));
            self.lines_disconnected(server);
            deflate = Some(false);
        }
        if let Some(on) = deflate {
            let id = self
                .net
                .call(server, "conn.binary", json!({ "deflate": on }));
            self.calls.insert(id, Pending::Quiet);
        }
        self.redraw();
    }

    /// Forgets the views of panes that are gone.
    pub(super) fn forget_views(&mut self) {
        let servers = &self.state.servers;
        self.lines.parked.retain(|(k, _)| {
            let sv = servers.get(&k.0);
            sv.is_some_and(|sv| sv.panes.contains_key(&k.1))
        });
    }

    /// A pane is not on screen any more.
    pub(super) fn hide(&mut self, key: PaneKey) {
        if self.copy.as_ref().is_some_and(|c| c.key == key) {
            self.close_copy_mode();
        }
        let Some(mut view) = self.panes.remove(&key) else {
            return;
        };
        let id = self
            .net
            .call(&key.0, "pane.detach", json!({ "target": key.1 }));
        self.calls.insert(id, Pending::Quiet);
        if far(&key.0) && self.lines.numbered.get(&key.0) == Some(&true) && view.has_snapshot {
            view.cut_off();
            view.shed();
            self.lines.parked.push((key, view));
            self.forget_views();
            if self.lines.parked.len() > PARKED {
                self.lines.parked.remove(0);
            }
        }
    }

    /// The panes that come on screen again start from what they were.
    pub(super) fn unpark(&mut self, visible: &HashSet<PaneKey>) {
        let again = |(k, _): &mut (PaneKey, PaneView)| visible.contains(k);
        for (key, mut view) in self.lines.parked.extract_if(.., again).collect::<Vec<_>>() {
            view.set_palette(self.palette());
            self.panes.entry(key).or_insert(view);
        }
    }

    /// Asks for a pane, for a view of `grid` cells.
    pub(super) fn attach(&mut self, key: PaneKey, grid: (u16, u16)) {
        // What the server can do is its first answer.
        let Some(&numbered) = self.lines.numbered.get(&key.0) else {
            return;
        };
        let mut params = json!({ "target": key.1 });
        let mut held = None;
        if numbered {
            // The pane has this size first, so what comes fits.
            self.resize_pending.remove(&key);
            self.send_size(&key, grid);
            params["lines"] = MOST_LINES.into();
        }
        if numbered && far(&key.0) {
            params["lines"] = FEW_LINES.into();
            let reading = self.reads(&key);
            if let Some(v) = self.panes.get_mut(&key) {
                v.rewrapped = false;
                held = v.term.lock().held();
                if let Some(h) = &held {
                    params["held"] = json!(Held {
                        end: h.end - v.line_delta,
                        ..h.clone()
                    });
                    let (lines, bytes) = if reading { READING } else { AGAIN };
                    params["lines"] = lines.into();
                    params["bytes"] = bytes.into();
                }
            }
        }
        let id = self.net.call(&key.0, "pane.attach", params);
        self.attaching.insert(key.clone());
        self.calls.insert(id, Pending::Attach(Attach { key, held }));
    }

    /// Whether the user reads something in this pane that has to stay where it is.
    fn reads(&self, key: &PaneKey) -> bool {
        self.copy.as_ref().is_some_and(|c| c.key == *key)
            || self.panes.get(key).is_some_and(PaneView::scrolled_back)
    }

    /// An empty terminal for a pane, with the settings.
    fn mirror(&self, (cols, rows): (u16, u16)) -> Terminal {
        let lines = self
            .setting("scrollback_lines")
            .and_then(Value::as_u64)
            .map_or(crate::term::SCROLLBACK, |n| n.min(10_000_000) as usize);
        let mut t = Terminal::new(cols.max(1), rows.max(1), lines);
        t.set_replies(false);
        if let Some((w, h)) = self.cell_px() {
            t.set_cell_pixels(w, h);
        }
        t.set_compression(self.setting_on("scrollback_compress", true));
        t
    }

    /// The answer to `pane.attach`, and the lines that came before it.
    fn attached(&mut self, asked: Attach, v: &Value, came: Option<net::Lines>) {
        let key = asked.key;
        self.attaching.remove(&key);
        let numbered = v.get("first_line").is_some();
        let pane = v.get("pane").cloned();
        let pane: Option<Pane> = pane.and_then(|p| serde_json::from_value(p).ok());
        let size = pane.map_or((80, 24), |p| (p.cols, p.rows));
        let mut term = self.mirror(came.as_ref().map_or(size, |l| l.size));
        let copying = self.copy.as_ref().is_some_and(|c| c.key == key);
        let reading = self.reads(&key);
        let mut view = match self.panes.remove(&key) {
            Some(v) => v,
            None => PaneView::with_scrollback(&key.0, &key.1, (80, 24), self.palette(), 0),
        };
        match came {
            Some(l) => {
                term.feed_snapshot_at(&l.data, l.first);
                term.import_blocks(&blocks_of(v), 0);
                let kept = v.get("kept").cloned();
                let same: Option<Same> = kept.and_then(|k| serde_json::from_value(k).ok());
                // Not if the lines here were wrapped anew since the request, nor if the cursor of
                // copy mode would be in others.
                let join = asked.held.zip(same).filter(|_| !view.rewrapped);
                let join = join.map(|(h, same)| Join { same, end: h.end });
                let join = join.filter(|j| !copying || j.same.moved(j.end) == 0);
                let new = Next {
                    term,
                    oldest: l.oldest,
                    credit: l.packed,
                };
                let credit = view.renew(new, join, reading);
                self.credit(&key, credit);
            }
            // They were left out for newer ones, which come next.
            None if numbered && view.has_snapshot => view.stale = false,
            None => {
                let text = v.get("snapshot_b64").and_then(Value::as_str);
                let bytes =
                    text.and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok());
                // Its events (title, colours, replies) are not news: the state has them.
                term.feed_snapshot(&bytes.unwrap_or_default());
                let new = Next {
                    oldest: term.first_stored_line(),
                    term,
                    credit: 0,
                };
                view.renew(new, None, false);
                if !numbered {
                    // The snapshot carries no OSC 133 marks: adopt the server's command blocks.
                    super::blocks::import(&mut view, v);
                }
            }
        }
        self.start_parser(&mut view);
        self.panes.insert(key.clone(), view);
        self.layout_tab = None;
        if !numbered {
            // The next layout pass sizes it to our grid; when that differs from the server's
            // size a debounced pane.resize follows. Force one now so last-writer-wins
            // re-asserts our size even if the grids already match.
            self.force_resize.insert(key);
        }
        self.redraw();
    }

    /// Tells the server that a pane's bytes are here.
    pub(super) fn credit(&self, key: &PaneKey, bytes: usize) {
        let num = lb_proto::model::pane_number(&key.1);
        if bytes > 0
            && let Some(a) = num.and_then(|n| self.net.acker(&key.0, n))
        {
            a.consumed(bytes, true);
        }
    }

    /// Numbered lines: they belong to an answer that comes next, or the pane starts anew.
    pub(super) fn lines_came(&mut self, l: net::Lines) {
        if l.re != 0 {
            self.lines.came.insert(l.re, l);
            return;
        }
        self.trace.snapshots += 1;
        let key: PaneKey = (l.server.clone(), format!("p{}", l.pane));
        let copying = self.copy.as_ref().is_some_and(|c| c.key == key);
        let reading = self.reads(&key);
        let term = far(&key.0).then(|| self.mirror(l.size));
        let Some(view) = self.panes.get_mut(&key).filter(|v| !v.stale) else {
            return self.credit(&key, l.packed);
        };
        view.traffic.count(l.packed, Instant::now());
        view.blocks_missing = true;
        let Some(mut term) = term else {
            // All of its lines, or as many as are worth having: a matter for its parser.
            let more = l.oldest < l.first;
            let fresh = Fresh {
                at: Some((l.first, l.size)),
                credit: l.packed,
                data: l.data,
            };
            return self.start_anew(&key, l.pane, fresh, more);
        };
        term.feed_snapshot_at(&l.data, l.first);
        let join = if view.next.is_none() && l.oldest < l.first {
            joins(view, &mut term, l.oldest)
        } else {
            None
        };
        let join = join.filter(|j| !copying || j.same.moved(j.end) == 0);
        let new = Next {
            term,
            oldest: l.oldest,
            credit: l.packed,
        };
        let credit = view.renew(new, join, reading);
        let anew = view.next.is_none();
        self.credit(&key, credit);
        if anew {
            self.parse_beside(&key);
        }
        self.redraw();
    }

    /// Gives a view that goes on with another terminal a parse thread for it.
    fn parse_beside(&mut self, key: &PaneKey) {
        if let Some(mut v) = self.panes.remove(key) {
            self.start_parser(&mut v);
            self.panes.insert(key.clone(), v);
        }
    }

    /// The lines' share of a turn of the loop: older ones to ask for, and views that go on with what
    /// is new because their reader is back at the end.
    pub(crate) fn lines_tick(&mut self) {
        let now = Instant::now();
        self.lines.at = None;
        let mut asks = Vec::new();
        let mut back = Vec::new();
        for (k, v) in self.panes.iter_mut() {
            if v.stale || !(v.rest.more || v.blocks_missing || v.next.is_some()) {
                continue;
            }
            let copying = self.copy.as_ref().filter(|c| c.key == *k);
            if v.next.is_some() && copying.is_none() && !v.scrolled_back() {
                back.push(k.clone());
                continue;
            }
            let scope = v.blocks.search_scope.map_or(i64::MIN, |(first, _)| first);
            let then = self.lines.then.as_ref().filter(|t| t.key == *k);
            v.rest.wanted = [
                v.search.is_some().then_some(scope),
                copying.filter(|c| c.cm.wants_all()).map(|_| i64::MIN),
                then.map(|t| t.line),
                self.find_all.line(k).map(|l| l + v.line_delta),
            ]
            .into_iter()
            .flatten()
            .min();
            let look = Look::of(&v.term.lock());
            let mut later = |t: Instant| {
                self.lines.at = Some(self.lines.at.map_or(t, |at| at.min(t)));
            };
            match v.rest.due(look, &v.traffic, self.last_input, now) {
                Due::Now(bytes) => asks.push((k.clone(), Some(bytes))),
                Due::At(t) => later(t),
                Due::Nothing => {}
            }
            if v.blocks_missing && v.next.is_none() {
                let calm = v.traffic.calm(now);
                if calm > now {
                    later(calm);
                } else {
                    v.blocks_missing = false;
                    asks.push((k.clone(), None));
                }
            }
        }
        for k in back {
            self.back_at_the_end(&k);
        }
        for (k, bytes) in asks {
            match bytes {
                Some(bytes) => self.ask_older(k, bytes, now),
                None => {
                    let params = json!({ "target": k.1, "last": BLOCKS });
                    let id = self.net.call(&k.0, "pane.blocks", params);
                    self.calls.insert(id, Pending::Blocks(k));
                }
            }
        }
    }

    /// The view goes on with what the pane is now.
    fn back_at_the_end(&mut self, key: &PaneKey) {
        let Some(v) = self.panes.get_mut(key) else {
            return;
        };
        let Some(next) = v.next.take() else { return };
        let credit = v.renew(*next, None, false);
        v.blocks_missing = true;
        self.credit(key, credit);
        self.parse_beside(key);
        self.redraw();
    }

    /// The command blocks of a pane that started anew.
    fn blocks_came(&mut self, key: &PaneKey, v: &Value) {
        if let Some(view) = self.panes.get_mut(key).filter(|v| !v.stale) {
            let delta = view.line_delta;
            view.term.lock().import_blocks(&blocks_of(v), delta);
            view.invalidate();
            self.redraw();
        }
    }

    fn ask_older(&mut self, key: PaneKey, bytes: usize, now: Instant) {
        let Some(v) = self.panes.get_mut(&key) else {
            return;
        };
        let place = v.term.lock().place();
        let there = Place {
            line: place.line - v.line_delta,
            ..place.clone()
        };
        let params = json!({
            "target": key.1,
            "place": there,
            "lines": MOST_LINES,
            "bytes": bytes,
        });
        let id = self.net.call(&key.0, "pane.lines", params);
        v.rest.ask(id, place, now);
        self.calls.insert(id, Pending::Older(key));
    }

    /// The answer to `pane.lines`; None when it was refused.
    fn older_came(&mut self, key: &PaneKey, id: u64, v: Option<&Value>, came: Option<net::Lines>) {
        let now = Instant::now();
        let rtt = self.state.servers.get(&key.0).and_then(|s| s.link.rtt_ms);
        let rtt = Duration::from_secs_f32(rtt.unwrap_or(0.0).max(0.0) / 1000.0);
        let Some(view) = self.panes.get_mut(key) else {
            return;
        };
        let Some(asked) = view.rest.asked.take_if(|a| a.id == id) else {
            return;
        };
        let number = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_i64);
        let Some(line) = number("line") else {
            // These lines are not there.
            let there = Some(asked.place.line - view.line_delta);
            let same_width = number("cols") == Some(i64::from(asked.place.cols));
            if number("oldest_line") > there || view.next.is_some() {
                // They are too old by now.
                view.rest.more = false;
            } else {
                // The pane has another width at the moment, or they are on the screen, which changes.
                view.rest.refused(now);
                if same_width && asked.place.above > 0 {
                    // What is here is not what the pane is: it starts anew.
                    view.cut_off();
                }
            }
            return self.lines_waited_for(key);
        };
        view.line_delta = asked.place.line - line;
        let Some(l) = came else {
            // None above, or the pane starts anew.
            view.rest.more = number("oldest_line") < Some(line);
            return self.lines_waited_for(key);
        };
        view.rest.answered(&asked, l.packed, rtt, now);
        view.rest.more = l.oldest < l.first;
        view.rest.placing = true;
        view.term.push_older(Older {
            data: l.data,
            lines: usize::try_from(line - l.first).unwrap_or(0),
            place: asked.place,
            blocks: v.map(blocks_of).unwrap_or_default(),
            delta: view.line_delta,
        });
        self.collect_parsed();
    }

    /// The parser has put older lines above the others, or could not.
    pub(super) fn older_in(&mut self, key: &PaneKey, above: Above) {
        let Some(view) = self.panes.get_mut(key) else {
            return;
        };
        view.rest.placing = false;
        let Some(below) = above.below else {
            // Others are here since the request; what is above them is still there.
            view.rest.more = true;
            view.rest.refused(Instant::now());
            return;
        };
        view.line_delta += above.moved;
        {
            let mut t = view.term.lock();
            match &mut view.search {
                Some(s) if above.moved == 0 => s.more_above(&t, below),
                Some(s) => s.touch(true),
                None => {}
            }
            if let Some(c) = self.copy.as_mut().filter(|c| c.key == *key) {
                c.cm.more_above(&mut t, above.moved);
            }
        }
        view.invalidate();
        self.lines_waited_for(key);
    }

    /// Does what waited for older lines, if they are here or if there are no more.
    fn lines_waited_for(&mut self, key: &PaneKey) {
        self.redraw();
        let Some(v) = self.panes.get(key) else { return };
        let first = match v.rest.missing() {
            true => v.term.lock().first_stored_line(),
            false => i64::MIN,
        };
        let ready = |t: &mut Then| t.key == *key && t.line >= first;
        let Some(then) = self.lines.then.take_if(ready) else {
            return;
        };
        if self.focused_key().as_ref() == Some(key) {
            match then.what {
                What::Action(name, args) => self.run_action(&name, args),
                What::Context(what, to) => self.context(what, to),
            }
        }
    }

    /// Whether the lines from `line` on are here, or as many as there are. If not, they are asked for,
    /// and `what` is done then, unless the user does something else.
    pub(super) fn lines_from(&mut self, key: &PaneKey, line: i64, what: What) -> bool {
        let Some(v) = self.panes.get(key).filter(|v| v.rest.missing()) else {
            return true;
        };
        if line >= v.term.lock().first_stored_line() {
            return true;
        }
        let key = key.clone();
        self.lines.then = Some(Then { key, line, what });
        self.redraw();
        false
    }

    /// The user does something else than wait.
    pub(super) fn waits_no_more(&mut self) {
        self.lines.then = None;
    }
}
