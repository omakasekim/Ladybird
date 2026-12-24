//! Parse threads and the input fast path (latency agent).
//!
//! Every attached pane gets a parse thread (term/pane_term.rs): the UI thread only forwards
//! output bytes to it and takes short locks to build the damaged rows of a frame, so a pane that
//! floods output can't hold back typing in another pane. `LB_PARSE_THREAD=0` parses on the UI
//! thread as before (A/B checks).
//!
//! Input priority: a key sent to a pane marks it "echo pending". When that pane's parser reports
//! new output, the next frame is drawn at once instead of waiting for the pacing slot (at most
//! one such early frame per display interval, so drawable acquisition never blocks), and the
//! echo is on screen at the next vsync even mid-flood.

use std::time::{Duration, Instant};

use lb_term::TermEvent;

use super::{App, PaneKey, UserEvent};
use crate::term::PaneView;
use crate::term::pane_term::Fresh;

/// How long a sent key waits for its echo before the fast path gives up on it.
const ECHO_WAIT: Duration = Duration::from_millis(500);
/// Above this many bytes held for full parse queues (all panes; term/pane_term.rs
/// `QUEUE_LIMIT`) the UI stops draining the network, so the net layer's backpressure reaches the
/// server again. Below it, other panes' output (echoes) keeps flowing past a flooding pane.
/// Longest a frame waits for a pane's lock before reusing that pane's previous rows.
pub(crate) const FRAME_LOCK_WAIT: Duration = Duration::from_millis(2);
pub(crate) const HELD_LIMIT: usize = 64 * 1024 * 1024;

pub(crate) struct ParseState {
    /// Parse threads on (default; `LB_PARSE_THREAD=0` turns them off).
    pub threads: bool,
    /// Pane that was sent a key, and when, until its echo arrives.
    pub key_pending: Option<(PaneKey, Instant)>,
    /// Draw the next frame now (an echo arrived).
    pub urgent: bool,
    last_urgent: Option<Instant>,
    evs: Vec<TermEvent>,
}

impl ParseState {
    pub fn new() -> ParseState {
        ParseState {
            threads: std::env::var("LB_PARSE_THREAD").map_or(true, |v| v != "0"),
            key_pending: None,
            urgent: false,
            last_urgent: None,
            evs: Vec::new(),
        }
    }

    /// Whether an echo frame may skip pacing now (one per `interval`).
    pub fn early_frame_ok(&mut self, now: Instant, interval: Duration) -> bool {
        if !self.urgent {
            return false;
        }
        if self.last_urgent.is_some_and(|t| now < t + interval) {
            return false;
        }
        self.last_urgent = Some(now);
        true
    }
}

/// Flow control: make sure `term` credits its consumed bytes to `server` (a no-op once set, or
/// while offline).
pub(crate) fn ensure_ack(
    net: &crate::net::Net,
    server: &str,
    pane: u32,
    term: &crate::term::PaneTerm,
) {
    if !term.has_ack()
        && let Some(a) = net.acker(server, pane)
    {
        term.set_ack(Box::new(move |n, idle| a.consumed(n, idle)));
    }
}

impl App {
    /// Start the parse thread of a freshly attached pane (after its snapshot is in).
    pub(crate) fn start_parser(&self, view: &mut PaneView) {
        if !self.parse.threads {
            return;
        }
        let proxy = self.proxy.clone();
        let name = view.id.clone();
        view.term.start_parser(
            &name,
            std::sync::Arc::new(move || {
                let _ = proxy.send_event(UserEvent::Wake);
            }),
        );
    }

    /// A key or IME text was sent to `k`: its echo gets the fast path.
    pub(crate) fn note_key_sent(&mut self, k: &PaneKey, at: Instant) {
        self.waits_no_more();
        self.parse.key_pending = Some((k.clone(), at));
    }

    /// Whether output for this pane goes to a parse thread.
    pub(crate) fn threaded(&self, server: &str, pane: u32) -> bool {
        // Pane ids are `p<num>`; avoid formatting a key on this hot path when possible.
        self.panes
            .iter()
            .any(|(k, v)| v.num == pane && k.0 == server && v.term.threaded())
    }

    /// Hand output (or a resync snapshot when `reset`) to the pane's parse thread without
    /// copying; panes without one parse inline through [`App::output`].
    pub(crate) fn output_owned(&mut self, server: &str, pane: u32, data: Vec<u8>, reset: bool) {
        let key: PaneKey = (server.to_string(), format!("p{pane}"));
        if let Some(v) = self.panes.get_mut(&key) {
            v.traffic.count(data.len(), Instant::now());
            // Somebody reads in what the pane was: it goes on out of sight.
            if let Some(next) = v.next.as_mut().filter(|_| !v.stale && !reset) {
                return next.feed(&data);
            }
        }
        match self.panes.get_mut(&key) {
            Some(v) if v.term.threaded() && !v.stale => {
                if let Some(k) = self.trace.key_at
                    && !self.trace.echoed
                {
                    self.trace.echoed = true;
                    eprintln!("lb-trace key->output {} us", k.elapsed().as_micros());
                }
                ensure_ack(&self.net, server, pane, &v.term);
                let mut evs = Vec::new();
                if reset {
                    v.term.push_reset(data, &mut evs);
                } else {
                    v.term.push(data, &mut evs);
                }
            }
            _ => self.output(server, pane, &data, reset),
        }
    }

    /// A snapshot with line numbers. Whether there are `more` lines above it.
    pub(super) fn start_anew(&mut self, key: &PaneKey, pane: u32, fresh: Fresh, more: bool) {
        let Some(v) = self.panes.get_mut(key) else {
            return;
        };
        ensure_ack(&self.net, &key.0, pane, &v.term);
        v.line_delta = 0;
        v.rest.again(more);
        // Its events are not news.
        v.term.push_reset(fresh, &mut Vec::new());
        if !v.term.threaded() {
            v.invalidate();
            if let Some(s) = &mut v.search {
                s.touch(true);
            }
            self.redraw();
        }
    }

    /// Output held for full parse queues, all panes of servers without flow control (a
    /// flow-controlled server holds a slow pane's output itself, so the UI keeps draining).
    pub(crate) fn parse_held(&self) -> usize {
        self.panes
            .iter()
            .filter(|(_, v)| v.term.held_bytes() > 0)
            .filter(|(k, _)| self.net.flow_window(&k.0) == 0)
            .map(|(_, v)| v.term.held_bytes())
            .sum()
    }

    /// Take what the parse threads produced: events, damage, resets. Cheap when nothing changed
    /// (two atomics per pane).
    pub(crate) fn collect_parsed(&mut self) {
        let mut evs = std::mem::take(&mut self.parse.evs);
        let now = Instant::now();
        if self
            .parse
            .key_pending
            .as_ref()
            .is_some_and(|(_, t)| now.duration_since(*t) > ECHO_WAIT)
        {
            self.parse.key_pending = None;
        }
        let mut any = false;
        let mut clips = Vec::new();
        let mut older = Vec::new();
        for (k, v) in self.panes.iter_mut() {
            if !v.term.threaded() && !v.rest.placing {
                continue;
            }
            evs.clear();
            v.term.flush_held(&mut evs);
            let c = v.term.collect(&mut evs);
            if c.reset {
                v.invalidate();
            }
            older.extend(c.above.map(|a| (k.clone(), a)));
            for e in evs.drain(..) {
                match e {
                    TermEvent::ClipboardSet(text) => clips.push(text),
                    TermEvent::Reply(_) => {}
                    _ => v.palette_dirty = true,
                }
            }
            if c.dirty || c.reset {
                any = true;
                if let Some(s) = &mut v.search {
                    s.touch(c.reset);
                }
                if self
                    .parse
                    .key_pending
                    .as_ref()
                    .is_some_and(|(pk, _)| pk == k)
                {
                    self.parse.key_pending = None;
                    self.parse.urgent = true;
                }
            }
        }
        self.parse.evs = evs;
        for text in clips {
            self.set_clipboard(&text, true);
        }
        for (k, above) in older {
            self.older_in(&k, above);
        }
        if any {
            self.redraw();
        }
    }
}
