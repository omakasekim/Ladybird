//! How a remote connection is doing: round-trip time, and whether the far side still answers.
//!
//! One small request at a time travels the same way as keys do, so the time includes what they
//! would wait for (a full send queue, a slow server). Shortly after typing it is measured at
//! most every few seconds, on an idle connection twice a minute.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

use super::{NetEvent, Shared};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pace {
    /// Between two measurements while the user types.
    pub(crate) active: Duration,
    /// And while nobody does.
    pub(crate) idle: Duration,
    /// No answer for this long: say so (the answer may still come).
    pub(crate) late: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace {
            active: Duration::from_secs(5),
            idle: Duration::from_secs(30),
            late: Duration::from_secs(5),
        }
    }
}

/// The lower median of the last few samples: one that got stuck behind a snapshot or a big
/// upload does not count.
#[derive(Default)]
struct Samples(VecDeque<f32>);

impl Samples {
    fn add(&mut self, ms: f32) -> f32 {
        if self.0.len() == 4 {
            self.0.pop_front();
        }
        self.0.push_back(ms);
        let mut v: Vec<f32> = self.0.iter().copied().collect();
        v.sort_by(f32::total_cmp);
        v.get((v.len() - 1) / 2).copied().unwrap_or(ms)
    }
}

/// Measure until the connection ends. `typed` is notified for every input sent.
pub(crate) async fn run(shared: Arc<Shared>, server: String, typed: Arc<Notify>, pace: Pace) {
    let report = |rtt_ms: Option<f32>, stalled: bool| {
        shared.push(NetEvent::Link {
            server: server.clone(),
            rtt_ms,
            stalled,
        });
    };
    let mut samples = Samples::default();
    let mut told: Option<f32> = None;
    loop {
        let sent = Instant::now();
        // Any answer will do, also a refusal (a share token may not ask this).
        let Some(mut reply) = shared.call_internal(
            &server,
            "server.info",
            serde_json::Value::Object(Default::default()),
        ) else {
            return;
        };
        let mut stalled = false;
        let answer = match tokio::time::timeout(pace.late, &mut reply).await {
            Ok(a) => a,
            Err(_) => {
                stalled = true;
                report(told, true);
                reply.await
            }
        };
        match answer {
            Err(_) => return,
            Ok(Err(e)) if e == super::offline() => return,
            Ok(_) => {}
        }
        let ms = samples.add(sent.elapsed().as_secs_f32() * 1000.0);
        // Small changes are noise: no wake-up for those.
        if stalled || told.is_none_or(|t| (ms - t).abs() > (t * 0.1).max(0.5)) {
            told = Some(ms);
            report(told, false);
        }
        tokio::time::sleep(pace.active).await;
        // Typing during that sleep left a permit: measure again at once.
        let _ = tokio::time::timeout(pace.idle.saturating_sub(pace.active), typed.notified()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_slow_sample_does_not_move_the_result() {
        let mut s = Samples::default();
        assert_eq!(s.add(900.0), 900.0);
        assert_eq!(s.add(40.0), 40.0);
        assert_eq!(s.add(42.0), 42.0);
        assert_eq!(s.add(41.0), 41.0);
        assert_eq!(s.add(800.0), 41.0);
        assert_eq!(s.add(43.0), 42.0);
        // A link that got slower shows it soon.
        for ms in [200.0, 200.0, 200.0] {
            s.add(ms);
        }
        assert_eq!(s.add(200.0), 200.0);
    }
}
