//! Undoable close (v0.7, docs/sessions.md "Undo a close").
//!
//! `pane.close`, `tab.close` and `session.kill` take an optional `undo_s`. With it the panes
//! leave the model at once (every client sees them gone and nothing can attach, type into or
//! resolve them), but their processes keep running for that many seconds and the answer
//! carries an `undo` id. `close.undo` puts them back: same pane numbers, processes, scrollback
//! and splits. When the time is up the panes are closed for good, exactly like a plain close.
//!
//! Nothing here is persisted: after a server restart a closed pane is simply closed. Another server that
//! goes on with the programs (`handover`) gets it, with the time that is left.

use crate::layout;
use crate::resume::Typed;
use crate::server::{ApiErr, ApiResult, Model, Server};
use crate::workspace::PaneRestore;
use lb_proto::model::{Direction, Node, Pane, Session, Status, StatusSource, StatusState, Tab};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Longest time a closed pane is kept.
pub const MAX_UNDO_S: f64 = 60.0;
/// Closes kept at once; an older one is closed for good when another arrives.
const MAX_KEPT: usize = 16;

/// (name, summary, params), listed by `api.list`.
pub const METHODS: &[(&str, &str, &str)] = &[(
    "close.undo",
    "Bring back what a close with `undo_s` removed, while its time is not up (default: the most recent one)",
    r#"{"undo?":"id"}"#,
)];

/// One pane taken out of the model.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Kept {
    num: u32,
    pane: Pane,
    shell: bool,
    typed: Option<Typed>,
    restore: Option<PaneRestore>,
}

/// One close.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    id: u64,
    /// Index of the session, and the whole session as it was.
    at: usize,
    session: Session,
    panes: Vec<Kept>,
    /// It is for good then.
    #[serde(with = "lb_common::mono")]
    end: Instant,
}

/// All of them, for another server.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Closes {
    list: Vec<Entry>,
    last: u64,
}

#[derive(Default)]
pub struct Closed {
    list: Mutex<Vec<Entry>>,
    next: AtomicU64,
}

/// The `undo_s` parameter: seconds, or `None` for a plain close.
pub fn undo_param(p: &Value) -> ApiResult<Option<Duration>> {
    match p.get("undo_s") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(s) if s.is_finite() && s >= 0.0 => {
                Ok((s > 0.0).then(|| Duration::from_secs_f64(s.min(MAX_UNDO_S))))
            }
            _ => Err(ApiErr::bad("undo_s must be a number of seconds")),
        },
    }
}

/// Close `nums` (all in one session): for good, or undoable for `undo`. Returns the answer of
/// the close method.
pub fn close(srv: &Arc<Server>, nums: &[u32], undo: Option<Duration>) -> Value {
    if let Some(d) = undo
        && let end = Instant::now() + d
        && let Some(id) = soft_close(srv, nums, end)
    {
        expire_at(srv, id, end);
        return json!({ "undo": format!("c{id}"), "undo_s": d.as_secs_f64() });
    }
    for n in nums {
        srv.close_pane(*n);
    }
    json!({})
}

fn expire_at(srv: &Arc<Server>, id: u64, end: Instant) {
    let s = srv.clone();
    srv.rt.spawn(async move {
        tokio::time::sleep_until(end.into()).await;
        let pass = s.gate.enter("closing for good").await;
        // Closing deletes scrollback files.
        let _ = tokio::task::spawn_blocking(move || {
            let _pass = pass;
            expire(&s, id);
        })
        .await;
    });
}

fn soft_close(srv: &Arc<Server>, nums: &[u32], end: Instant) -> Option<u64> {
    let (id, oldest) = {
        let mut m = srv.model.lock();
        let first = nums.iter().find_map(|n| m.locate(&format!("p{n}")))?;
        let (at, session) = (first.0, m.sessions[first.0].clone());
        let mut panes = Vec::with_capacity(nums.len());
        for &num in nums {
            let (shell, restore) = (m.shells.contains(&num), m.restore.get(&num).cloned());
            let typed = m.typed.get(&num).cloned();
            if let Some(pane) = m.remove_pane(num) {
                m.restore.remove(&num);
                panes.push(Kept {
                    num,
                    pane,
                    shell,
                    typed,
                    restore,
                });
            }
        }
        if panes.is_empty() {
            return None;
        }
        // Registered while the model is still locked, so a process that exits right now finds
        // its pane either in the model or here.
        let id = srv.closed.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut l = srv.closed.list.lock();
        l.push(Entry {
            id,
            at,
            session,
            panes,
            end,
        });
        (id, (l.len() > MAX_KEPT).then(|| l.remove(0)))
    };
    for &num in nums {
        if let Some(rt) = srv.pane_rt(num) {
            for c in rt.detach_all() {
                c.attached.lock().remove(&num);
                c.drop_pane(num);
            }
        }
    }
    if let Some(e) = oldest {
        finish(srv, e);
    }
    srv.changed();
    srv.fleets.poke();
    Some(id)
}

/// The time of close `id` is up.
fn expire(srv: &Server, id: u64) {
    let e = {
        let mut l = srv.closed.list.lock();
        l.iter().position(|e| e.id == id).map(|i| l.remove(i))
    };
    if let Some(e) = e {
        finish(srv, e);
    }
}

fn finish(srv: &Server, e: Entry) {
    for k in &e.panes {
        srv.close_pane(k.num);
    }
}

/// Go on with what another server has closed: until the time is up, it can be undone.
#[cfg(unix)]
pub(crate) fn take_over(srv: &Arc<Server>, closes: Closes) {
    let ends: Vec<(u64, Instant)> = closes.list.iter().map(|e| (e.id, e.end)).collect();
    srv.closed.next.store(closes.last, Ordering::Relaxed);
    *srv.closed.list.lock() = closes.list;
    for (id, end) in ends {
        expire_at(srv, id, end);
    }
}

impl Closed {
    #[cfg(unix)]
    pub(crate) fn hand_over(&self) -> Closes {
        Closes {
            list: self.list.lock().clone(),
            last: self.next.load(Ordering::Relaxed),
        }
    }

    /// Pane numbers currently kept (shutdown removes their files).
    pub fn numbers(&self) -> Vec<u32> {
        let l = self.list.lock();
        l.iter().flat_map(|e| &e.panes).map(|k| k.num).collect()
    }

    /// Pane `num` is closed for good; there is nothing left to bring back.
    pub fn forget(&self, num: u32) {
        for e in self.list.lock().iter_mut() {
            e.panes.retain(|k| k.num != num);
        }
    }

    /// The process of a kept pane exited: a shell is gone for good (it would have closed its
    /// pane), a command keeps its exit code for the undo. True when the pane is kept here.
    pub fn on_exit(&self, num: u32, code: i32, status: Status) -> bool {
        let mut l = self.list.lock();
        for e in l.iter_mut() {
            if let Some(i) = e.panes.iter().position(|k| k.num == num) {
                if e.panes[i].shell {
                    e.panes.remove(i);
                } else {
                    let p = &mut e.panes[i].pane;
                    p.exit_code = Some(code);
                    p.pid = None;
                    p.status = status;
                }
                return true;
            }
        }
        false
    }
}

pub fn call(srv: &Arc<Server>, method: &str, p: &Value) -> ApiResult<Value> {
    if method != "close.undo" {
        return Err(ApiErr::not_found(format!("unknown method {method}")));
    }
    let want = match p.get("undo") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .and_then(|s| s.strip_prefix('c'))
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| ApiErr::bad("undo must be an id from a close"))?,
        ),
    };
    let gone = || ApiErr::not_found("nothing to bring back: the time to undo is over");
    let out = {
        let mut m = srv.model.lock();
        let e = {
            let mut l = srv.closed.list.lock();
            // A close whose shells have all exited has nothing left to restore.
            l.retain(|e| !e.panes.is_empty());
            let i = match want {
                Some(id) => l.iter().position(|e| e.id == id),
                None => l.len().checked_sub(1),
            }
            .ok_or_else(gone)?;
            l.remove(i)
        };
        restore(&mut m, e)
    };
    // What happened to them meanwhile was not kept anywhere but in the pane itself.
    for id in out["panes"].as_array().into_iter().flatten() {
        if let Some(rt) = id
            .as_str()
            .and_then(lb_proto::model::pane_number)
            .and_then(|n| srv.pane_rt(n))
        {
            srv.republish(&rt);
            // Its agent may have ended.
            srv.check_foreground(&rt, Instant::now());
        }
    }
    srv.changed();
    srv.fleets.poke();
    Ok(out)
}

/// The tree with only the leaves `keep` accepts.
fn filtered(node: &Node, keep: &dyn Fn(&str) -> bool) -> Option<Node> {
    let mut ids = Vec::new();
    layout::leaves(node, &mut ids);
    let mut out = Some(node.clone());
    for id in ids.iter().filter(|id| !keep(id)) {
        out = out.and_then(|n| layout::remove(n, id));
    }
    out
}

/// Same splits and panes; ratios may differ (dividers move on their own).
fn same_shape(a: &Node, b: &Node) -> bool {
    match (a, b) {
        (Node::Pane { pane: x }, Node::Pane { pane: y }) => x == y,
        (
            Node::Split {
                split: s1,
                children: c1,
                ..
            },
            Node::Split {
                split: s2,
                children: c2,
                ..
            },
        ) => s1 == s2 && c1.len() == c2.len() && c1.iter().zip(c2).all(|(x, y)| same_shape(x, y)),
        _ => false,
    }
}

/// Put a close back: the old splits when the tab still looks the way the close left it, else a
/// split next to its active pane; closed tabs and sessions return to their old place.
fn restore(m: &mut Model, e: Entry) -> Value {
    let back = |id: &str| e.panes.iter().any(|k| k.pane.id == id);
    let mut focus: Option<(String, String, String)> = None;
    for (ti, old) in e.session.tabs.iter().enumerate() {
        let mut ids = Vec::new();
        layout::leaves(&old.layout, &mut ids);
        ids.retain(|id| back(id));
        let Some(first) = old
            .active_pane
            .clone()
            .filter(|p| back(p))
            .or_else(|| ids.first().cloned())
        else {
            continue;
        };
        let sid = if let Some((si, i)) = m.find_tab(&old.id) {
            let tab = &mut m.sessions[si].tabs[i];
            rejoin(tab, old, &ids, &back);
            m.sessions[si].id.clone()
        } else {
            let Some(l) = filtered(&old.layout, &back) else {
                continue;
            };
            let si = match m.sessions.iter().position(|s| s.id == e.session.id) {
                Some(i) => i,
                None => {
                    let at = e.at.min(m.sessions.len());
                    m.sessions.insert(
                        at,
                        Session {
                            tabs: Vec::new(),
                            active_tab: None,
                            ..e.session.clone()
                        },
                    );
                    at
                }
            };
            let tabs = &mut m.sessions[si].tabs;
            tabs.insert(
                ti.min(tabs.len()),
                Tab {
                    active_pane: Some(first.clone()),
                    zoomed: old.zoomed.clone().filter(|z| layout::contains(&l, z)),
                    layout: l,
                    ..old.clone()
                },
            );
            m.sessions[si].id.clone()
        };
        let active = e.session.active_tab.as_deref() == Some(old.id.as_str());
        if focus.is_none() || active {
            focus = Some((sid, old.id.clone(), first));
        }
    }
    let mut panes = Vec::with_capacity(e.panes.len());
    for k in e.panes {
        let mut pane = k.pane;
        // Labels are unique: another pane may have taken this one's meanwhile.
        if let Some(l) = &pane.label
            && m.panes.values().any(|p| p.label.as_ref() == Some(l))
        {
            pane.label = None;
        }
        panes.push(json!(pane.id));
        if k.shell {
            m.shells.insert(k.num);
        }
        if let Some(t) = k.typed {
            m.typed.insert(k.num, t);
        }
        if let Some(r) = k.restore {
            m.restore.insert(k.num, r);
        }
        m.panes.insert(k.num, pane);
    }
    if let Some((sid, tid, pid)) = &focus
        && let Some((si, ti)) = m.find_tab(tid)
    {
        m.active_session = Some(sid.clone());
        m.sessions[si].active_tab = Some(tid.clone());
        m.sessions[si].tabs[ti].active_pane = Some(pid.clone());
    }
    let (session, tab, pane) = focus.unwrap_or_default();
    json!({ "session": session, "tab": tab, "pane": pane, "panes": panes })
}

/// Panes `ids` go back into `tab`, which was `old` before the close.
fn rejoin(tab: &mut Tab, old: &Tab, ids: &[String], back: &dyn Fn(&str) -> bool) {
    let mut now = Vec::new();
    layout::leaves(&tab.layout, &mut now);
    let left = filtered(&old.layout, &|id| !back(id) && now.iter().any(|n| n == id));
    let whole = filtered(&old.layout, &|id| back(id) || now.iter().any(|n| n == id));
    match (left, whole) {
        (Some(l), Some(w)) if same_shape(&l, &tab.layout) => {
            tab.layout = w;
            tab.zoomed = None;
        }
        _ => {
            for id in ids {
                let near = tab
                    .active_pane
                    .clone()
                    .filter(|a| layout::contains(&tab.layout, a))
                    .or_else(|| now.first().cloned());
                if let Some(near) = near {
                    layout::split(&mut tab.layout, &near, id, Direction::Right, 0.5);
                    tab.zoomed = None;
                }
            }
        }
    }
}

/// The status of a kept pane whose command ended with `code`.
pub fn exit_status(state: StatusState, code: i32) -> Status {
    Status {
        state,
        reason: (code != 0).then(|| format!("exit {code}")),
        since: crate::server::now_s(),
        source: StatusSource::Exit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_proto::model::SplitDir;

    fn pane(num: u32) -> Pane {
        Pane {
            id: format!("p{num}"),
            label: None,
            title: "zsh".into(),
            cwd: "/".into(),
            command: vec!["zsh".into()],
            pid: None,
            cols: 80,
            rows: 24,
            status: exit_status(StatusState::Idle, 0),
            agent: None,
            exit_code: None,
            resume: None,
            created_at: 0,
            git: None,
            lineage: None,
            attention: Default::default(),
        }
    }

    fn row(children: Vec<Node>) -> Node {
        let n = children.len() as f32;
        Node::Split {
            split: SplitDir::Row,
            ratios: vec![1.0 / n; children.len()],
            children,
        }
    }

    fn model(tabs: &[(&str, Node)]) -> Model {
        let mut m = Model::default();
        let mut s = Session {
            id: "s1".into(),
            name: "main".into(),
            tabs: Vec::new(),
            active_tab: tabs.first().map(|t| t.0.to_string()),
            created_at: 1,
        };
        for (id, l) in tabs {
            let mut ids = Vec::new();
            layout::leaves(l, &mut ids);
            for i in &ids {
                let n = lb_proto::model::pane_number(i).unwrap();
                m.panes.insert(n, pane(n));
                m.shells.insert(n);
            }
            s.tabs.push(Tab {
                id: id.to_string(),
                title: id.to_string(),
                layout: l.clone(),
                active_pane: ids.first().cloned(),
                zoomed: None,
            });
        }
        m.sessions.push(s);
        m.active_session = Some("s1".into());
        m
    }

    fn take(m: &mut Model, nums: &[u32]) -> Entry {
        let at = m.locate(&format!("p{}", nums[0])).unwrap().0;
        let session = m.sessions[at].clone();
        let panes = nums
            .iter()
            .map(|&num| Kept {
                num,
                shell: m.shells.contains(&num),
                typed: m.typed.get(&num).cloned(),
                restore: None,
                pane: m.remove_pane(num).unwrap(),
            })
            .collect();
        Entry {
            id: 1,
            at,
            session,
            panes,
            end: Instant::now(),
        }
    }

    #[test]
    fn a_pane_returns_to_its_exact_place() {
        let l = row(vec![
            layout::leaf("p1"),
            Node::Split {
                split: SplitDir::Column,
                ratios: vec![0.25, 0.75],
                children: vec![layout::leaf("p2"), layout::leaf("p3")],
            },
        ]);
        let mut m = model(&[("t1", l.clone())]);
        let agent = Typed {
            command: vec!["claude".into()],
            ..Typed::default()
        };
        m.typed.insert(2, agent.clone());
        let e = take(&mut m, &[2]);
        assert!(!layout::contains(&m.sessions[0].tabs[0].layout, "p2"));
        assert!(m.typed.is_empty());
        let r = restore(&mut m, e);
        assert_eq!(m.typed.get(&2), Some(&agent));
        assert_eq!(m.sessions[0].tabs[0].layout, l);
        assert_eq!(m.sessions[0].tabs[0].active_pane.as_deref(), Some("p2"));
        assert_eq!(r["pane"], "p2");
        assert!(m.panes.contains_key(&2) && m.shells.contains(&2));
    }

    #[test]
    fn a_changed_tab_gets_the_pane_as_a_split() {
        let mut m = model(&[("t1", row(vec![layout::leaf("p1"), layout::leaf("p2")]))]);
        let e = take(&mut m, &[2]);
        // Meanwhile p1 was split.
        m.panes.insert(9, pane(9));
        assert!(layout::split(
            &mut m.sessions[0].tabs[0].layout,
            "p1",
            "p9",
            Direction::Below,
            0.5
        ));
        restore(&mut m, e);
        let mut ids = Vec::new();
        layout::leaves(&m.sessions[0].tabs[0].layout, &mut ids);
        ids.sort();
        assert_eq!(ids, ["p1", "p2", "p9"]);
    }

    #[test]
    fn a_tab_and_a_whole_session_come_back_in_place() {
        let mut m = model(&[
            ("t1", layout::leaf("p1")),
            ("t2", row(vec![layout::leaf("p2"), layout::leaf("p3")])),
            ("t3", layout::leaf("p4")),
        ]);
        let before = m.sessions.clone();
        let e = take(&mut m, &[2, 3]);
        assert_eq!(m.sessions[0].tabs.len(), 2);
        restore(&mut m, e);
        assert_eq!(m.sessions[0].tabs, before[0].tabs);
        assert_eq!(m.sessions[0].active_tab.as_deref(), Some("t2"));

        let e = take(&mut m, &[1, 2, 3, 4]);
        assert!(m.sessions.is_empty());
        let r = restore(&mut m, e);
        assert_eq!(m.sessions.len(), 1);
        assert_eq!(m.sessions[0].name, "main");
        assert_eq!(m.sessions[0].tabs, before[0].tabs);
        assert_eq!(r["session"], "s1");
        assert_eq!(r["tab"], "t2", "the tab that was active");
    }

    #[test]
    fn closes_undo_in_any_order() {
        let l = row(vec![layout::leaf("p1"), layout::leaf("p2")]);
        // Last first: exactly as it was.
        let mut m = model(&[("t1", l.clone())]);
        let a = take(&mut m, &[1]);
        let b = take(&mut m, &[2]);
        assert!(m.sessions.is_empty());
        restore(&mut m, b);
        restore(&mut m, a);
        assert_eq!(m.sessions[0].tabs[0].layout, l);
        // First first: both are back, in one tab.
        let a = take(&mut m, &[1]);
        let b = take(&mut m, &[2]);
        restore(&mut m, a);
        restore(&mut m, b);
        assert_eq!(m.sessions.len(), 1);
        assert_eq!(m.sessions[0].tabs.len(), 1);
        let mut ids = Vec::new();
        layout::leaves(&m.sessions[0].tabs[0].layout, &mut ids);
        ids.sort();
        assert_eq!(ids, ["p1", "p2"]);
    }

    #[test]
    fn a_taken_label_is_dropped_and_exits_are_kept() {
        let mut m = model(&[("t1", row(vec![layout::leaf("p1"), layout::leaf("p2")]))]);
        m.panes.get_mut(&2).unwrap().label = Some("api".into());
        let e = take(&mut m, &[2]);
        m.panes.get_mut(&1).unwrap().label = Some("api".into());
        restore(&mut m, e);
        assert_eq!(m.panes[&2].label, None);

        // A shell that exits while kept is gone; a command keeps its exit code.
        m.shells.remove(&2);
        let c = Closed::default();
        let mut e = take(&mut m, &[1, 2]);
        e.panes[0].shell = true;
        c.list.lock().push(e);
        assert_eq!(c.numbers(), [1, 2]);
        assert!(c.on_exit(1, 0, exit_status(StatusState::Idle, 0)));
        assert!(c.on_exit(2, 3, exit_status(StatusState::Failed, 3)));
        assert!(!c.on_exit(7, 0, exit_status(StatusState::Idle, 0)));
        let l = c.list.lock();
        assert_eq!(l[0].panes.len(), 1);
        assert_eq!(l[0].panes[0].pane.exit_code, Some(3));
        assert_eq!(l[0].panes[0].pane.status.reason.as_deref(), Some("exit 3"));
    }

    #[test]
    fn undo_seconds_are_checked() {
        assert!(undo_param(&json!({})).unwrap().is_none());
        assert!(undo_param(&json!({ "undo_s": 0 })).unwrap().is_none());
        assert_eq!(
            undo_param(&json!({ "undo_s": 1e9 })).unwrap(),
            Some(Duration::from_secs(60))
        );
        assert!(undo_param(&json!({ "undo_s": -1 })).is_err());
        assert!(undo_param(&json!({ "undo_s": "8" })).is_err());
    }
}
