//! Live-region announcements for pane status changes ("claude is waiting for you").
//!
//! Status transitions are found by diffing pane statuses between tree builds, so they need no
//! hook in the event code. Announcements are throttled: at most one per [`GAP`], and changes
//! that pile up meanwhile are merged into one message ("3 panes need you").

use crate::chrome::data;
use crate::i18n::{self, K};
use crate::model::AppState;
use lb_proto::model::{Need, StatusState};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const GAP: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Announcer {
    last: HashMap<(String, String), StatusState>,
    seeded: bool,
    /// (pane name, new state) waiting to be announced.
    pending: Vec<(String, StatusState)>,
    last_emit: Option<Instant>,
    /// Current live-region text.
    text: String,
    /// Alternates a trailing zero-width space so a repeated message is announced again.
    flip: bool,
    /// A message the user caused (copy mode on/off, quick select): said at the next update,
    /// ahead of the status throttle. Dropped if no update comes within [`SAY_TTL`].
    said: Option<(String, Instant)>,
}

/// How long a [`Announcer::say`] message waits for assistive tech to ask for an update.
pub const SAY_TTL: Duration = Duration::from_secs(5);

fn worth_saying(s: StatusState, agent: bool) -> bool {
    match s {
        StatusState::Waiting | StatusState::Failed => true,
        StatusState::Done => agent,
        StatusState::Idle | StatusState::Working => false,
    }
}

impl Announcer {
    fn note_statuses(&mut self, st: &AppState) {
        for sv in st.servers.values() {
            for p in sv.panes.values() {
                let key = (sv.id.clone(), p.id.clone());
                // "Password:" of a running command is a question too.
                let s = if p.attention.need.is_some_and(Need::asks) {
                    StatusState::Waiting
                } else {
                    p.status.state
                };
                let before = self.last.insert(key, s);
                if self.seeded && before != Some(s) && worth_saying(s, p.agent.is_some()) {
                    let name = data::pane_name(p).to_owned();
                    self.pending.retain(|(n, _)| *n != name);
                    self.pending.push((name, s));
                }
            }
        }
        self.last.retain(|(srv, pane), _| {
            st.servers
                .get(srv)
                .is_some_and(|sv| sv.panes.contains_key(pane))
        });
        self.seeded = true;
    }

    /// Announce `msg` at the next update (the latest one wins).
    pub fn say(&mut self, msg: String, now: Instant) {
        self.said = Some((msg, now));
    }

    /// Notes status changes and returns the live-region text for this update.
    pub fn step(&mut self, st: &AppState, now: Instant) -> String {
        self.note_statuses(st);
        if let Some((msg, at)) = self.said.take()
            && now.saturating_duration_since(at) <= SAY_TTL
        {
            self.flip = !self.flip;
            self.text = msg;
            if self.flip {
                self.text.push('\u{200B}');
            }
            // Status changes keep piling up and follow after the gap.
            self.last_emit = Some(now);
            return self.text.clone();
        }
        if !self.pending.is_empty() && self.last_emit.is_none_or(|t| now >= t + GAP) {
            let msg = match self.pending.as_slice() {
                [(name, s)] => i18n::f(
                    match s {
                        StatusState::Waiting => K::AxAnnWaiting,
                        StatusState::Failed => K::AxAnnFailed,
                        _ => K::AxAnnDone,
                    },
                    &[name],
                ),
                many => {
                    let need: Vec<&(String, StatusState)> = many
                        .iter()
                        .filter(|(_, s)| matches!(s, StatusState::Waiting | StatusState::Failed))
                        .collect();
                    match need.as_slice() {
                        [] => {
                            let names: Vec<&str> = many.iter().map(|(n, _)| n.as_str()).collect();
                            i18n::f(K::AxAnnDone, &[&names.join(", ")])
                        }
                        [(name, s)] => i18n::f(
                            if *s == StatusState::Waiting {
                                K::AxAnnWaiting
                            } else {
                                K::AxAnnFailed
                            },
                            &[name],
                        ),
                        n => i18n::f(K::AxAnnMany, &[&n.len().to_string()]),
                    }
                }
            };
            self.pending.clear();
            self.last_emit = Some(now);
            self.flip = !self.flip;
            self.text = msg;
            if self.flip {
                self.text.push('\u{200B}');
            }
        }
        self.text.clone()
    }

    /// When a held-back announcement becomes due.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        if self.said.is_some() {
            return Some(now);
        }
        if self.pending.is_empty() {
            return None;
        }
        Some(self.last_emit.map_or(now, |t| t + GAP))
    }
}
