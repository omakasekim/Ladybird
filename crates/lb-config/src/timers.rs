//! Lua timers: `ladybird.after(s, fn)`, `ladybird.every(s, fn)`, `ladybird.cancel(id)` and
//! `ladybird.reload()`.
//!
//! Timers live on the Lua thread: the thread waits on its command channel with a timeout equal
//! to the next due timer, then runs due callbacks with the normal 30 s watchdog. Nothing runs on
//! the server's event loop and there is no busy loop; with no timers the thread just blocks.
//! A reload builds a new Lua state, which drops every timer of the old one.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mlua::{Function, Table, Value as LV};
use serde_json::json;

use crate::runtime::Host;

/// Upper bound on live timers per Lua state (a runaway `every` loop cannot eat memory).
const MAX_TIMERS: usize = 1024;
/// Shortest allowed delay / period.
const MIN_DELAY: Duration = Duration::from_millis(10);
/// Longest allowed delay / period (30 days).
const MAX_DELAY: Duration = Duration::from_secs(30 * 24 * 3600);

pub(crate) const REGISTRY: &str = "lb_timers";

struct Timer {
    id: u64,
    due: Instant,
    every: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct Queue {
    next: u64,
    items: Vec<Timer>,
}

impl Queue {
    pub(crate) fn add(&mut self, after: Duration, every: Option<Duration>) -> Result<u64, String> {
        if self.items.len() >= MAX_TIMERS {
            return Err(format!("too many timers (max {MAX_TIMERS})"));
        }
        self.next += 1;
        self.items.push(Timer {
            id: self.next,
            due: Instant::now() + after,
            every,
        });
        Ok(self.next)
    }

    pub(crate) fn cancel(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|t| t.id != id);
        self.items.len() != before
    }

    /// Time until the next timer is due (zero if one is overdue), or None with no timers.
    pub(crate) fn next_wait(&self, now: Instant) -> Option<Duration> {
        self.items
            .iter()
            .map(|t| t.due.saturating_duration_since(now))
            .min()
    }

    /// Due timers as `(id, one_shot)`, in due order. Repeating timers are rescheduled from
    /// `now` (no catch-up bursts after a long callback); one-shot timers are removed.
    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<(u64, bool)> {
        let mut due: Vec<(Instant, u64, bool)> = Vec::new();
        self.items.retain_mut(|t| {
            if t.due > now {
                return true;
            }
            due.push((t.due, t.id, t.every.is_none()));
            match t.every {
                Some(p) => {
                    t.due = now + p;
                    true
                }
                None => false,
            }
        });
        due.sort_by_key(|d| d.0);
        due.into_iter().map(|(_, id, once)| (id, once)).collect()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }
}

fn delay(secs: f64) -> mlua::Result<Duration> {
    if !secs.is_finite() || secs < 0.0 {
        return Err(mlua::Error::RuntimeError(format!(
            "timer delay must be a number of seconds >= 0, got {secs}"
        )));
    }
    // `from_secs_f64` panics past ~1.8e19 s: a huge delay is simply the maximum.
    Ok(Duration::try_from_secs_f64(secs)
        .unwrap_or(MAX_DELAY)
        .clamp(MIN_DELAY, MAX_DELAY))
}

/// Install `after`, `every`, `cancel` and `reload` on the `ladybird` table.
pub(crate) fn install(
    lua: &mlua::Lua,
    lb: &Table,
    queue: Arc<Mutex<Queue>>,
    host: Arc<dyn Host>,
    loaded: Arc<AtomicBool>,
) -> mlua::Result<()> {
    lua.set_named_registry_value(REGISTRY, lua.create_table()?)?;

    let add = |queue: Arc<Mutex<Queue>>, repeat: bool| {
        move |lua: &mlua::Lua, (secs, f): (f64, Function)| -> mlua::Result<u64> {
            let d = delay(secs)?;
            let id = queue
                .lock()
                .map_err(|_| mlua::Error::RuntimeError("timer queue poisoned".into()))?
                .add(d, repeat.then_some(d))
                .map_err(mlua::Error::RuntimeError)?;
            let reg: Table = lua.named_registry_value(REGISTRY)?;
            reg.set(id, f)?;
            Ok(id)
        }
    };
    lb.set("after", lua.create_function(add(queue.clone(), false))?)?;
    lb.set("every", lua.create_function(add(queue.clone(), true))?)?;

    let q = queue;
    lb.set(
        "cancel",
        lua.create_function(move |lua, id: u64| {
            let had = q.lock().map(|mut q| q.cancel(id)).unwrap_or(false);
            let reg: Table = lua.named_registry_value(REGISTRY)?;
            reg.set(id, LV::Nil)?;
            Ok(had)
        })?,
    )?;

    // reload(): ask the server to re-read init.lua once the current callback has returned. The
    // request goes out from a helper thread because the server's reload waits for this (busy)
    // Lua thread; calling it inline would deadlock until the reload timeout.
    let requested = Arc::new(AtomicBool::new(false));
    lb.set(
        "reload",
        lua.create_function(move |_, ()| {
            if !loaded.load(Ordering::Relaxed) {
                return Err(mlua::Error::RuntimeError(
                    "ladybird.reload() can't run while init.lua is loading; call it from an \
                     action, handler or timer"
                        .into(),
                ));
            }
            if requested.swap(true, Ordering::Relaxed) {
                return Ok(());
            }
            let host = host.clone();
            let spawned = std::thread::Builder::new()
                .name("ladybird-lua-reload".into())
                .spawn(move || {
                    let _ = host.call(None, "config.reload", json!({}));
                });
            if spawned.is_err() {
                requested.store(false, Ordering::Relaxed);
                return Err(mlua::Error::RuntimeError(
                    "could not start the reload thread".into(),
                ));
            }
            Ok(())
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_orders_reschedules_and_cancels() {
        let mut q = Queue::default();
        let a = q.add(Duration::from_millis(30), None).unwrap_or(0);
        let b = q
            .add(Duration::from_millis(10), Some(Duration::from_millis(10)))
            .unwrap_or(0);
        let c = q.add(Duration::from_secs(60), None).unwrap_or(0);
        let now = Instant::now();
        assert!(
            q.next_wait(now)
                .is_some_and(|d| d <= Duration::from_millis(10))
        );
        let later = now + Duration::from_millis(40);
        assert_eq!(q.take_due(later), vec![(b, false), (a, true)]);
        assert_eq!(q.len(), 2, "one-shot removed, repeating kept");
        assert!(q.cancel(c));
        assert!(!q.cancel(c));
        assert!(q.cancel(b));
        assert_eq!(q.next_wait(later), None);
    }

    #[test]
    fn queue_is_bounded() {
        let mut q = Queue::default();
        for _ in 0..MAX_TIMERS {
            assert!(q.add(Duration::from_secs(1), None).is_ok());
        }
        assert!(q.add(Duration::from_secs(1), None).is_err());
    }

    #[test]
    fn delay_validation() {
        assert!(delay(-1.0).is_err());
        assert!(delay(f64::NAN).is_err());
        assert_eq!(delay(0.0).ok(), Some(MIN_DELAY));
        assert_eq!(delay(1e12).ok(), Some(MAX_DELAY));
        // Regression (hardening v6): these panicked in `Duration::from_secs_f64`.
        assert_eq!(delay(1e20).ok(), Some(MAX_DELAY));
        assert_eq!(delay(f64::MAX).ok(), Some(MAX_DELAY));
    }
}
