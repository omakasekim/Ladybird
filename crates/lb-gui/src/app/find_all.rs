//! Find in all panes: asks every connected server (`search.scrollback`), and goes to the line that
//! was chosen. Also `pane.reveal`, which does the same for `lb search --jump`.

use super::{App, LOCAL, PaneKey, Pending};
use crate::chrome::data;
use crate::i18n::{self, K};
use crate::model::{FindGroup, FindHit, FindTarget, Focus, Intent, SearchView};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Typing rests this long before a search goes out.
const PAUSE: Duration = Duration::from_millis(120);
/// The newest lines shown of each pane.
const PER_PANE: usize = 50;
/// A pane that is not here after this long is not coming.
const JUMP_FOR: Duration = Duration::from_secs(10);
/// Matches looked at to find the chosen line again.
const NEAR: usize = 4000;

#[derive(Default)]
pub(crate) struct State {
    query: (String, bool, bool),
    /// Of the query; an answer to an older one is dropped.
    asked: u64,
    due: Option<Instant>,
    /// Servers that have not answered yet. One request each at a time.
    flight: HashSet<String>,
    /// The results shown belong to the present query.
    fresh: bool,
    jump: Option<Jump>,
}

/// Where to go once the pane is there and searched.
struct Jump {
    key: PaneKey,
    /// Absolute line on the server.
    line: i64,
    /// The whole line, for a match of the find field.
    text: Option<String>,
    until: Instant,
}

impl State {
    /// The line that a pane goes to as soon as it can, numbered as on its server.
    pub(super) fn line(&self, pane: &PaneKey) -> Option<i64> {
        let jump = self.jump.as_ref().filter(|j| j.key == *pane);
        jump.map(|j| j.line)
    }
}

impl App {
    /// Opens the overlay; the text of the find field comes along.
    pub(crate) fn find_all_open(&mut self) {
        let from_field = self.state.search.is_some();
        let q = from_field.then(|| self.chrome.search.query());
        if from_field {
            self.intent(Intent::SearchClose);
        }
        self.chrome.find_all.start(q);
        self.state.overlays.find_all = true;
        let (query, regex, case) = self.chrome.find_all.query();
        self.find_all_typed(query, regex, case);
        self.find_all.due = self.find_all.due.map(|_| Instant::now());
    }

    pub(crate) fn find_all_typed(&mut self, query: String, regex: bool, case: bool) {
        let f = &mut self.find_all;
        f.query = (query, regex, case);
        f.asked += 1;
        f.fresh = false;
        let v = &mut self.state.find_all;
        v.error = None;
        if f.query.0.is_empty() {
            f.due = None;
            v.busy = false;
            v.groups.clear();
            v.notes.clear();
            v.generation += 1;
            return;
        }
        v.busy = true;
        let at = Instant::now() + PAUSE;
        f.due = Some(at);
        self.redraw_at = Some(self.redraw_at.map_or(at, |t| t.min(at)));
    }

    /// Sends the search once typing has paused.
    pub(crate) fn find_all_tick(&mut self) {
        if self.find_all.due.is_none_or(|t| t > Instant::now()) {
            return;
        }
        self.find_all.due = None;
        let online: Vec<String> = data::servers(&self.state)
            .filter(|s| s.conn == crate::model::Conn::Online)
            .map(|s| s.id.clone())
            .collect();
        for s in online {
            // The answer to the one before sends this one.
            if !self.find_all.flight.contains(&s) {
                self.find_all_send(&s);
            }
        }
        self.find_all_settle();
    }

    fn find_all_send(&mut self, server: &str) {
        let (query, regex, case) = &self.find_all.query;
        let id = self.net.call(
            server,
            "search.scrollback",
            json!({
                "pattern": query,
                "literal": !regex,
                "case_sensitive": case,
                "per_pane": PER_PANE,
                "limit": 1000,
            }),
        );
        self.find_all.flight.insert(server.to_owned());
        self.calls.insert(id, Pending::FindAll(self.find_all.asked));
    }

    fn find_all_settle(&mut self) {
        let busy = !self.find_all.flight.is_empty() || self.find_all.due.is_some();
        self.state.find_all.busy = busy;
        if !busy && !self.find_all.fresh {
            self.find_all_fresh();
        }
        self.redraw();
    }

    /// The first word on the present query replaces what the last one found.
    fn find_all_fresh(&mut self) {
        if !std::mem::replace(&mut self.find_all.fresh, true) {
            self.state.find_all.groups.clear();
            self.state.find_all.notes.clear();
            self.state.find_all.generation += 1;
        }
    }

    pub(crate) fn find_all_answer(
        &mut self,
        server: &str,
        asked: u64,
        answer: Result<Value, lb_proto::RpcError>,
    ) {
        self.find_all.flight.remove(server);
        if asked != self.find_all.asked {
            // Typed on meanwhile. Unless the pause still runs, it is this server's turn.
            if self.find_all.due.is_none() && !self.find_all.query.0.is_empty() {
                self.find_all_send(server);
            }
            return self.find_all_settle();
        }
        self.find_all_fresh();
        match answer {
            Ok(v) => {
                let (query, regex, _) = &self.find_all.query;
                let literal = (!regex).then_some(query.as_str());
                let groups = groups(server, &v, literal);
                let view = &mut self.state.find_all;
                view.groups.extend(groups);
                let mut sorted = std::mem::take(&mut view.groups);
                let here = self.state.focus.as_ref();
                let order: Vec<&str> = data::servers(&self.state).map(|s| s.id.as_str()).collect();
                // Stable: the server lists panes as the sidebar does.
                sorted.sort_by_key(|g| {
                    let focused = here.is_some_and(|f| f.server == g.server && f.pane == g.pane);
                    (!focused, order.iter().position(|s| *s == g.server))
                });
                self.state.find_all.groups = sorted;
            }
            Err(e) if e.message == "offline" => {}
            Err(e) if e.message.starts_with("bad regex") => {
                self.state.find_all.error = Some(e.message);
            }
            Err(e) => {
                let name = self.state.servers.get(server).map_or(server, |s| &s.name);
                let note = find_all_note(name, &e.message);
                self.state.find_all.notes.push(note);
            }
        }
        self.state.find_all.generation += 1;
        self.find_all_settle();
    }

    /// Goes to a line that was found, with the find field open on the same text.
    pub(crate) fn find_all_go(&mut self, to: FindTarget) {
        let focus = self
            .state
            .servers
            .get(&to.server)
            .and_then(|sv| data::focus_pane(sv, &to.pane));
        let Some(focus) = focus else {
            // Closed since the search.
            return self.find_all_open();
        };
        self.state.overlays.find_all = false;
        let (query, regex, case) = self.chrome.find_all.query();
        self.unzoom_for(&focus);
        self.intent(Intent::Focus(focus));
        self.chrome.search.start(&query);
        self.state.search = Some(SearchView {
            regex,
            case,
            ..Default::default()
        });
        self.search_query = Some((query, regex, case));
        self.search_on = None;
        self.jump(to.server, to.pane, to.line, Some(to.text));
    }

    /// A pane behind a zoomed one is not on screen.
    fn unzoom_for(&mut self, f: &Focus) {
        let sv = self.state.servers.get(&f.server);
        let zoomed = sv
            .and_then(|sv| data::locate(sv, &f.pane))
            .and_then(|(_, t)| t.zoomed.clone());
        if let Some(z) = zoomed.filter(|z| *z != f.pane) {
            let off = json!({ "target": z, "on": false });
            self.call(&f.server, "pane.zoom", off);
        }
    }

    pub(crate) fn jump(&mut self, server: String, pane: String, line: i64, text: Option<String>) {
        self.find_all.jump = Some(Jump {
            key: (server, pane),
            line,
            text,
            until: Instant::now() + JUMP_FOR,
        });
        self.redraw();
    }

    /// Finishes a jump as soon as its pane is attached, sized and searched, and has the line.
    pub(crate) fn jump_tick(&mut self) {
        let Some(j) = &mut self.find_all.jump else {
            return;
        };
        let now = Instant::now();
        if j.until < now {
            self.find_all.jump = None;
            return;
        }
        let Some(v) = self.panes.get_mut(&j.key) else {
            return;
        };
        if v.rect.w <= 0.0 || v.stale || self.force_resize.contains(&j.key) {
            return;
        }
        let line = j.line + v.line_delta;
        if v.rest.missing() && line < v.term.lock().first_stored_line() {
            // On its way (app/lines.rs), however long that takes.
            j.until = now + JUMP_FOR;
            return;
        }
        let mut current = None;
        if let Some(text) = &j.text
            && self
                .state
                .search
                .as_ref()
                .is_some_and(|s| s.error.is_none())
        {
            let Some(s) = v.search.as_mut().filter(|s| s.search.is_done()) else {
                return;
            };
            current = same_line(&v.term.lock(), s.search.matches(), line, text);
            s.current = current.or(s.current);
        }
        let mut t = v.term.lock();
        let at = current.and_then(|i| {
            let m = v.search.as_mut()?.search.matches().get(i)?.start.0;
            Some(m)
        });
        center(&mut t, at.unwrap_or(line));
        drop(t);
        v.scroll.stop();
        v.invalidate();
        if let (Some(i), Some(sv)) = (current, &mut self.state.search) {
            sv.current = i + 1;
        }
        self.find_all.jump = None;
        self.redraw();
    }

    /// `agents.next`: whoever waits for an answer, and then the failures nobody has seen.
    pub(crate) fn next_agent(&mut self) {
        match crate::chrome::sidebar::next_needing(&self.state) {
            Some(f) => {
                self.state.overlays = Default::default();
                self.intent(Intent::Focus(f));
            }
            None => self.notice(i18n::t(K::NoAgentWaits).into()),
        }
    }

    /// `session.new` and `tab.new`: what was made gets the focus.
    pub(crate) fn open_new(&mut self, server: Option<String>, method: &str, params: Value) {
        let server = server.unwrap_or_else(|| LOCAL.to_string());
        let id = self.net.call(&server, method, params);
        self.calls.insert(id, Pending::Opened(self.moves));
    }
}

/// Brings a line to the middle of the view unless it is well inside it.
pub(crate) fn center(t: &mut lb_term::Terminal, line: i64) {
    let rows = i64::from(t.rows());
    let top = t.viewport_to_abs(0);
    if line < top || line >= top + rows {
        let first = t.first_abs_line();
        t.scroll_to_abs_line((line - rows / 2).max(first));
    }
}

/// The match on the line that was chosen. The server's line numbers are only near once a pane was
/// resized or its output went on, so the text decides, then the distance.
fn same_line(
    t: &lb_term::Terminal,
    matches: &[lb_term::search::SearchMatch],
    line: i64,
    text: &str,
) -> Option<usize> {
    let mut near: Vec<usize> = (0..matches.len()).collect();
    let far = |i: &usize| (matches[*i].start.0 - line).abs();
    if near.len() > NEAR {
        near.select_nth_unstable_by_key(NEAR, far);
        near.truncate(NEAR);
    }
    near.sort_by_key(far);
    let text = text.trim_matches('…');
    let on_it = |i: &&usize| {
        let row = t.text_abs(matches[**i].start.0, matches[**i].start.0);
        let row = row.trim();
        !row.is_empty() && (text.contains(row) || row.contains(text.trim()))
    };
    near.iter().find(on_it).or(near.first()).copied()
}

/// The hits of an answer by pane, the newest first.
fn groups(server: &str, v: &Value, literal: Option<&str>) -> Vec<FindGroup> {
    let mut out: Vec<FindGroup> = Vec::new();
    for m in v["matches"].as_array().into_iter().flatten() {
        let (Some(pane), Some(line), Some(text)) =
            (m["pane"].as_str(), m["line"].as_i64(), m["text"].as_str())
        else {
            continue;
        };
        let hit = FindHit {
            line,
            span: span(&m["span"], text, literal),
            text: text.to_owned(),
        };
        match out.iter_mut().find(|g| g.pane == pane) {
            Some(g) => g.hits.push(hit),
            None => out.push(FindGroup {
                server: server.to_owned(),
                pane: pane.to_owned(),
                total: 0,
                hits: vec![hit],
            }),
        }
    }
    for g in &mut out {
        g.hits.reverse();
        let total = v["counts"][&g.pane].as_u64().unwrap_or(0) as usize;
        // Servers before 0.9 give neither counts nor a share for each pane.
        g.total = total.max(g.hits.len());
        g.hits.truncate(PER_PANE);
    }
    out
}

/// The matched bytes of a line. Servers before 0.9 do not say; plain text is looked up.
fn span(v: &Value, text: &str, literal: Option<&str>) -> (usize, usize) {
    let at = |i: usize| v[i].as_u64().map(|n| n as usize);
    if let (Some(a), Some(b)) = (at(0), at(1))
        && a <= b
        && text.get(a..b).is_some()
    {
        return (a, b);
    }
    literal
        .and_then(|q| text.find(q).map(|a| (a, a + q.len())))
        .unwrap_or((0, 0))
}

/// Why a server is missing from the results. One without the method is from before `lb search`.
pub(crate) fn find_all_note(name: &str, message: &str) -> String {
    if message.starts_with("unknown method") {
        i18n::f(K::FindAllOld, &[name])
    } else {
        i18n::f(K::FindAllFailed, &[name, message])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_server_is_named_without_its_raw_error() {
        let old = find_all_note("devbox", "unknown method search.scrollback");
        assert!(
            old.contains("devbox") && !old.contains("unknown method"),
            "{old}"
        );
        let other = find_all_note("devbox", "disk on fire");
        assert!(
            other.contains("devbox") && other.contains("disk on fire"),
            "{other}"
        );
    }

    #[test]
    fn answers_are_grouped_newest_first() {
        let v = json!({
            "matches": [
                { "pane": "p1", "line": 5, "text": "a needle", "span": [2, 8] },
                { "pane": "p1", "line": 9, "text": "b needle", "span": [2, 99] },
                { "pane": "p2", "line": 1, "text": "바늘 하나" },
                { "pane": "p3" },
            ],
            "counts": { "p1": 70 },
        });
        let g = groups("local", &v, Some("needle"));
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].total, g[1].total), (70, 1));
        let lines: Vec<i64> = g[0].hits.iter().map(|h| h.line).collect();
        assert_eq!(lines, [9, 5]);
        // A span that does not fit the text is not trusted.
        assert_eq!(g[0].hits[0].span, (2, 8));
        assert_eq!(g[1].hits[0].span, (0, 0));
        assert_eq!(span(&Value::Null, "바늘 하나", Some("하나")), (7, 13));
    }

    #[test]
    fn the_chosen_line_is_found_by_its_text() {
        let mut t = lb_term::Terminal::new(10, 4, 1000);
        t.feed(b"needle one\r\nneedle two\r\nx\r\nneedle two\r\nthe long needle line\r\n");
        let mut s = lb_term::search::Search::new("needle", None).unwrap();
        s.run(&t);
        let m = s.matches().to_vec();
        assert_eq!(same_line(&t, &m, 3, "needle one"), Some(0));
        // Twice the same text: the nearer one.
        assert_eq!(same_line(&t, &m, 0, "needle two"), Some(1));
        assert_eq!(same_line(&t, &m, 9, "needle two"), Some(2));
        // Wrapped here, one line on the server.
        assert_eq!(same_line(&t, &m, 0, "the long needle line"), Some(3));
        // Gone: the nearest match.
        assert_eq!(same_line(&t, &m, 0, "cleared"), Some(0));
        assert_eq!(same_line(&t, &[], 0, "x"), None);
    }
}
