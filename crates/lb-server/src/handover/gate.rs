//! Bringing the server to rest, and back to work if it stays after all.
//!
//! Two things have to be true at one moment before another program can go on from here:
//!
//! - Nothing is half done. Whoever changes something is inside the [`Gate`] for as long as that takes.
//!   A closed gate lets nobody in, and once the last one has left, the state is one that a client could
//!   have seen.
//! - Nobody has bytes in their hands. The tasks that read and write connections ([`Task`]) stop where they
//!   can say what they have read but not used, and what they have not written yet.

use parking_lot::{Condvar, Mutex};
use std::borrow::Cow;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

type Name = Cow<'static, str>;

/// Typing. It waits while a program does not take it, but not once the gate is closed: then it goes over as
/// it is.
pub const INPUT: &str = "pane.input";

struct Inside {
    id: u64,
    what: Name,
    since: Instant,
    /// [`Gate::enter_unhurried`]
    unhurried: bool,
}

#[derive(Default)]
struct State {
    closed: bool,
    /// Somebody wants to close it.
    wanted: bool,
    next: u64,
    inside: Vec<Inside>,
}

impl State {
    fn names(&self, which: impl Fn(&Inside) -> bool) -> Vec<String> {
        let some = self.inside.iter().filter(|i| which(i));
        some.map(|i| i.what.to_string()).collect()
    }
}

pub struct Gate {
    st: Mutex<State>,
    /// Somebody left, or it was opened.
    cv: Condvar,
    /// The same as `State::closed`, for tasks.
    closed: watch::Sender<bool>,
    /// The same as `State::closed` or `State::wanted`.
    wanted: watch::Sender<bool>,
}

impl Default for Gate {
    fn default() -> Gate {
        Gate {
            st: Mutex::default(),
            cv: Condvar::new(),
            closed: watch::Sender::new(false),
            wanted: watch::Sender::new(false),
        }
    }
}

/// Wanting the gate closed; dropped when that is over.
pub struct Wanted(Arc<Gate>);

impl Drop for Wanted {
    fn drop(&mut self) {
        self.0.set(|st| st.wanted = false);
    }
}

/// Being inside; dropped by leaving.
pub struct Pass {
    gate: Arc<Gate>,
    id: u64,
}

impl Pass {
    /// What this is, now that it is known, for whoever has to wait for it.
    pub fn name(&self, what: &str) {
        let mut st = self.gate.st.lock();
        if let Some(i) = st.inside.iter_mut().find(|i| i.id == self.id) {
            i.what = Cow::Owned(what.to_owned());
        }
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        self.gate.st.lock().inside.retain(|i| i.id != self.id);
        self.gate.cv.notify_all();
    }
}

impl Gate {
    fn admit(self: &Arc<Self>, st: &mut State, what: Name, unhurried: bool) -> Pass {
        st.next += 1;
        let id = st.next;
        st.inside.push(Inside {
            id,
            what,
            since: Instant::now(),
            unhurried,
        });
        Pass {
            gate: self.clone(),
            id,
        }
    }

    /// `None` while the gate is closed.
    pub fn try_enter(self: &Arc<Self>, what: impl Into<Name>) -> Option<Pass> {
        let mut st = self.st.lock();
        (!st.closed).then(|| self.admit(&mut st, what.into(), false))
    }

    /// For what happens by itself, in a task.
    pub async fn enter(self: &Arc<Self>, what: &'static str) -> Pass {
        loop {
            if let Some(p) = self.try_enter(what) {
                return p;
            }
            self.opened().await;
        }
    }

    /// For what can wait, like saving: it also stays out while somebody wants the gate closed. Otherwise one of
    /// them would always be inside when the disk is slow.
    pub async fn enter_unhurried(self: &Arc<Self>, what: &'static str) -> Pass {
        loop {
            {
                let mut st = self.st.lock();
                if !st.closed && !st.wanted {
                    return self.admit(&mut st, what.into(), true);
                }
            }
            let _ = self.wanted.subscribe().wait_for(|wanted| !wanted).await;
        }
    }

    /// Resolves when the gate is open, which it may not be any more by then.
    pub async fn opened(&self) {
        // The sender lives as long as `self`.
        let _ = self.closed.subscribe().wait_for(|closed| !closed).await;
    }

    /// For what happens by itself, in a thread.
    pub fn enter_blocking(self: &Arc<Self>, what: &'static str) -> Pass {
        let mut st = self.st.lock();
        while st.closed {
            self.cv.wait(&mut st);
        }
        self.admit(&mut st, what.into(), false)
    }

    /// For what follows from something that has happened already, like the end of a program: also through
    /// a closed gate, which then has to be waited for.
    pub fn join(self: &Arc<Self>, what: &'static str) -> Pass {
        self.admit(&mut self.st.lock(), what.into(), false)
    }

    fn set(&self, f: impl FnOnce(&mut State)) {
        let mut st = self.st.lock();
        f(&mut st);
        self.closed.send_replace(st.closed);
        self.wanted.send_replace(st.closed || st.wanted);
        drop(st);
        self.cv.notify_all();
    }

    pub fn want(self: &Arc<Self>) -> Wanted {
        self.set(|st| st.wanted = true);
        Wanted(self.clone())
    }

    /// Whoever is inside for long, and could go on later, should leave.
    pub fn is_wanted(&self) -> bool {
        let st = self.st.lock();
        st.closed || st.wanted
    }

    pub fn is_closed(&self) -> bool {
        self.st.lock().closed
    }

    pub fn close(&self) {
        self.set(|st| st.closed = true);
    }

    pub fn open(&self) {
        self.set(|st| st.closed = false);
    }

    /// Before it is closed, while everybody still comes and goes: wait until nobody saves anything. Otherwise
    /// says who does, or what has been going on for longer than `age`: a closed gate would keep all others
    /// waiting for it.
    pub fn wait_quiet(&self, age: Duration, until: Instant) -> Result<(), Vec<String>> {
        let mut st = self.st.lock();
        loop {
            let slow = |i: &Inside| !i.unhurried && i.what != INPUT && i.since.elapsed() > age;
            let slow = st.names(slow);
            if !slow.is_empty() {
                return Err(slow);
            }
            let saving = st.names(|i| i.unhurried);
            if saving.is_empty() {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(saving);
            }
            // Others may become slow meanwhile.
            self.cv.wait_until(&mut st, until.min(Instant::now() + age));
        }
    }

    /// Wait until nobody is inside. Otherwise says who is.
    pub fn wait_empty(&self, until: Instant) -> Result<(), Vec<String>> {
        let mut st = self.st.lock();
        while !st.inside.is_empty() {
            if self.cv.wait_until(&mut st, until).timed_out() && !st.inside.is_empty() {
                return Err(st.names(|_| true));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Count {
    all: usize,
    resting: usize,
}

/// All tasks that stop at a point of their own.
pub struct Tasks {
    count: Mutex<Count>,
    cv: Condvar,
    stop: watch::Sender<bool>,
}

impl Default for Tasks {
    fn default() -> Tasks {
        Tasks {
            count: Mutex::default(),
            cv: Condvar::new(),
            stop: watch::Sender::new(false),
        }
    }
}

/// One of them, for as long as it lives.
pub struct Task {
    all: Arc<Tasks>,
    stop: watch::Receiver<bool>,
}

impl Task {
    /// Resolves when it is to stop.
    pub async fn asked(&mut self) {
        if self.stop.wait_for(|stop| *stop).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Whether it is to stop.
    pub fn is_asked(&self) -> bool {
        *self.stop.borrow()
    }

    /// Stopped, until it is to go on.
    pub async fn rest(&mut self) {
        let _resting = Resting::new(&self.all);
        let _ = self.stop.wait_for(|stop| !*stop).await;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.all.count.lock().all -= 1;
        self.all.cv.notify_all();
    }
}

struct Resting<'a>(&'a Tasks);

impl Resting<'_> {
    fn new(all: &Tasks) -> Resting<'_> {
        all.count.lock().resting += 1;
        all.cv.notify_all();
        Resting(all)
    }
}

impl Drop for Resting<'_> {
    fn drop(&mut self) {
        self.0.count.lock().resting -= 1;
        self.0.cv.notify_all();
    }
}

impl Tasks {
    pub fn join(self: &Arc<Self>) -> Task {
        self.count.lock().all += 1;
        Task {
            all: self.clone(),
            stop: self.stop.subscribe(),
        }
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    /// Returns once all of them do (they only have to be woken), so that stopping them again right after
    /// does not take one for resting that is on its way.
    pub fn go_on(&self) {
        self.stop.send_replace(false);
        let until = Instant::now() + Duration::from_secs(5);
        let mut c = self.count.lock();
        while c.resting > 0 {
            if self.cv.wait_until(&mut c, until).timed_out() {
                return;
            }
        }
    }

    /// Wait until all of them rest. Otherwise says how many do not.
    pub fn wait_rest(&self, until: Instant) -> Result<(), usize> {
        let mut c = self.count.lock();
        while c.resting < c.all {
            if self.cv.wait_until(&mut c, until).timed_out() && c.resting < c.all {
                return Err(c.all - c.resting);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn a_closed_gate_waits_for_those_inside() {
        let g = Arc::new(Gate::default());
        let p = g.try_enter("a request").unwrap();
        p.name("pane.close");
        g.close();
        assert!(g.try_enter("another").is_none());
        let short = Instant::now() + Duration::from_millis(20);
        assert_eq!(g.wait_empty(short), Err(vec!["pane.close".to_string()]));
        // What follows from the first one is not kept out, or nobody would ever leave.
        let q = g.join("its end");
        drop(p);
        assert_eq!(g.wait_empty(short), Err(vec!["its end".to_string()]));
        let g2 = g.clone();
        let t = std::thread::spawn(move || g2.wait_empty(soon()));
        drop(q);
        assert_eq!(t.join().unwrap(), Ok(()));
        g.open();
        assert!(g.try_enter("another").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn who_waits_outside_goes_on() {
        let g = Arc::new(Gate::default());
        g.close();
        let (a, b) = (g.clone(), g.clone());
        let task = tokio::spawn(async move { a.enter("a task").await });
        let thread = std::thread::spawn(move || b.enter_blocking("a thread"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!task.is_finished() && !thread.is_finished());
        assert_eq!(g.wait_empty(Instant::now()), Ok(()));
        g.open();
        let (p, q) = (task.await.unwrap(), thread.join().unwrap());
        assert_eq!(g.wait_quiet(Duration::ZERO, soon()).unwrap_err().len(), 2);
        assert_eq!(g.wait_quiet(Duration::from_secs(60), soon()), Ok(()));
        drop((p, q));
        assert_eq!(g.wait_quiet(Duration::ZERO, soon()), Ok(()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_can_wait_stays_out() {
        let g = Arc::new(Gate::default());
        let saving = g.enter_unhurried("saving").await;
        let wanted = g.want();
        // However short it has been going on: it takes as long as the disk does.
        let age = Duration::from_secs(60);
        assert_eq!(
            g.wait_quiet(age, Instant::now()),
            Err(vec!["saving".into()])
        );
        let g2 = g.clone();
        let quiet = std::thread::spawn(move || g2.wait_quiet(age, soon()));
        drop(saving);
        assert_eq!(quiet.join().unwrap(), Ok(()));
        let g2 = g.clone();
        let task = tokio::spawn(async move { g2.enter_unhurried("saving").await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Requests are not kept waiting for a change that has not begun.
        drop(g.enter("a request").await);
        assert!(!task.is_finished() && g.is_wanted());
        g.close();
        drop(wanted);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!task.is_finished() && g.is_wanted());
        g.open();
        drop(task.await.unwrap());
        assert!(!g.is_wanted());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tasks_stop_and_go_on() {
        let all = Arc::new(Tasks::default());
        let done = Arc::new(Mutex::new(Vec::new()));
        for i in 0..3 {
            let (mut t, done) = (all.join(), done.clone());
            tokio::spawn(async move {
                t.asked().await;
                assert!(t.is_asked());
                if i == 2 {
                    // Ends instead: nobody waits for it.
                    return;
                }
                t.rest().await;
                done.lock().push(i);
            });
        }
        let a = all.clone();
        let wait = move |until| {
            let a = a.clone();
            tokio::task::spawn_blocking(move || a.wait_rest(until))
        };
        let short = Instant::now() + Duration::from_millis(20);
        assert_eq!(wait(short).await.unwrap(), Err(3));
        all.stop();
        assert_eq!(wait(soon()).await.unwrap(), Ok(()));
        assert!(done.lock().is_empty());
        let a = all.clone();
        tokio::task::spawn_blocking(move || a.go_on())
            .await
            .unwrap();
        while done.lock().len() < 2 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}
