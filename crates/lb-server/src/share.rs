//! Multiplayer: scoped share tokens, presence and input taps.
//!
//! - **Share tokens** (`share.create/list/revoke`, owner only) let someone else attach to a
//!   session or a single pane. A *viewer* can attach and read; a *controller* can also type into
//!   the shared panes. Neither can run commands, change the layout, read the clipboard or touch the
//!   config. Tokens are random 256-bit values shown once; only their SHA-256 is stored, in
//!   `$LADYBIRD_HOME/shares.json` (0600). Every request of a scoped connection is checked here
//!   ([`handle_scoped`]) before it reaches the API, and every event pushed to one is filtered
//!   ([`scoped_event`]). Expired and revoked tokens are refused at the handshake, on every request,
//!   and their live connections are closed within a second ([`reaper`]).
//! - **Presence** (`presence.set/list`, event `presence`): who is attached to which pane, with a
//!   display name and an optional focus/cursor. Coalesced to at most 20 broadcasts a second.
//! - **Input taps** (`pane.tap`, owner only): copies of the input written to a pane, as
//!   `pane.input_tap` events, for `lb record --input`.
//! - **`pane.feed`** (owner only): write terminal bytes into a pane as if the program printed
//!   them, through the session-import sanitizer (`lb replay`).

use crate::api::respond;
use crate::conn::ConnQueue;
use crate::handover::gate::Pass;
use crate::server::{ApiErr, ApiResult, Server};
use crate::shareclock::{self, Mark, Reading};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lb_proto::model::Node;
use lb_proto::{ErrorCode, Request, StateSnapshot};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::Notify;

/// Prefix of share tokens, so they are never confused with the owner token.
pub const TOKEN_PREFIX: &str = "lbs_";
/// Longest display name kept.
const MAX_NAME: usize = 64;
/// Longest a share may live (30 days).
pub const MAX_EXPIRY_S: u64 = 30 * 24 * 3600;
/// Escape bytes held back between `pane.feed` calls while a sequence is incomplete.
const MAX_CARRY: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Controller,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Controller => "controller",
        }
    }
}

/// What a share token reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every session (no `--session`/`--pane`).
    All,
    /// One session, by id; panes created in it later are included.
    Session(String),
    /// One pane, by id (`p3`).
    Pane(String),
}

/// The rights of a connection that authenticated with a share token.
#[derive(Clone, Debug)]
pub struct Grant {
    pub id: String,
    pub label: Option<String>,
    pub role: Role,
    pub scope: Scope,
}

/// One entry of `shares.json`. The token itself is never stored.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareRec {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    /// Lowercase hex SHA-256 of the token.
    pub hash: String,
    pub role: Role,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub pane: Option<String>,
    pub created_at: u64,
    #[serde(default)]
    pub expires_at: Option<u64>,
    /// What is left of it on a clock nobody can set (`shareclock.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mark: Option<Mark>,
}

impl ShareRec {
    /// Expired by whichever clock says so first. After a restart of the computer with its clock
    /// set back, nothing says how long it was off: refused until the clock is right.
    fn live(&self, now: &Reading) -> bool {
        self.expires_at.is_none_or(|e| now.wall_ms / 1000 < e)
            && self
                .mark
                .as_ref()
                .is_none_or(|m| m.left(now) > 0 && !m.set_back(now))
    }

    /// Give a share made before 0.7.1 its second clock. What is left can never be more than it
    /// was made for.
    fn arm(&mut self, now: &Reading) {
        if let (None, Some(e)) = (&self.mark, self.expires_at) {
            let left = e.saturating_mul(1000).saturating_sub(now.wall_ms);
            let whole = e.saturating_sub(self.created_at).min(MAX_EXPIRY_S) * 1000;
            self.mark = Some(Mark::new(left.min(whole), now));
        }
    }

    fn grant(&self) -> Grant {
        let scope = match (&self.pane, &self.session) {
            (Some(p), _) => Scope::Pane(p.clone()),
            (None, Some(s)) => Scope::Session(s.clone()),
            (None, None) => Scope::All,
        };
        Grant {
            id: self.id.clone(),
            label: self.label.clone(),
            role: self.role,
            scope,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct ShareFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    shares: Vec<ShareRec>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Presence {
    name: Option<String>,
    focus: Option<String>,
    cursor: Option<[u16; 2]>,
}

/// What another server gets ([`Shares::hand_over`]). Connections by their number.
#[cfg(unix)]
#[derive(Serialize, Deserialize)]
struct Given {
    recs: Vec<ShareRec>,
    presence: Vec<(u64, Presence)>,
    taps: Vec<(u32, Vec<u64>)>,
    carry: Vec<(u32, String)>,
}

pub struct Shares {
    path: PathBuf,
    recs: Mutex<Vec<ShareRec>>,
    presence: Mutex<HashMap<u64, Presence>>,
    pub presence_dirty: Notify,
    /// A share-token connection authenticated: the reaper starts ticking (footprint: no
    /// idle wakeups while nobody is connected with a share token).
    pub reaper_kick: Notify,
    /// A page connected: [`page_beat`] starts.
    pub beat_kick: Notify,
    /// A share that ends was made: [`keep_time`] starts.
    timed_kick: Notify,
    taps: Mutex<HashMap<u32, Vec<Weak<ConnQueue>>>>,
    any_taps: AtomicBool,
    carry: Mutex<HashMap<u32, Vec<u8>>>,
}

pub fn sha256_hex(data: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, data);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && !a.is_empty()
        && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn random_hex(n: usize) -> std::io::Result<String> {
    let mut b = vec![0u8; n];
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    }
    #[cfg(windows)]
    crate::windows::random_bytes(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn unauthorized(m: impl Into<String>) -> ApiErr {
    ApiErr {
        code: ErrorCode::Unauthorized,
        message: m.into(),
    }
}

impl Shares {
    /// Load `shares.json` from `home` (a missing or broken file means no shares).
    pub fn load(home: &std::path::Path) -> Shares {
        let path = home.join("shares.json");
        let mut recs = match std::fs::read(&path) {
            Ok(b) => match serde_json::from_slice::<ShareFile>(&b) {
                Ok(f) => f.shares,
                Err(e) => {
                    // The next share replaces the file: keep this one.
                    let kept = crate::journal::set_aside(home, "shares.json");
                    crate::log(&format!(
                        "shares.json is damaged ({e}), so no share link works any more; kept as {}",
                        kept.as_deref().unwrap_or("shares.json")
                    ));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        let now = shareclock::now();
        for r in &mut recs {
            r.arm(&now);
        }
        Shares {
            path,
            recs: Mutex::new(recs),
            presence: Mutex::new(HashMap::new()),
            presence_dirty: Notify::new(),
            reaper_kick: Notify::new(),
            beat_kick: Notify::new(),
            timed_kick: Notify::new(),
            taps: Mutex::new(HashMap::new()),
            any_taps: AtomicBool::new(false),
            carry: Mutex::new(HashMap::new()),
        }
    }

    /// Write `shares.json`, with what is left of each share as of now.
    fn save(&self, recs: &[ShareRec]) -> std::io::Result<()> {
        let now = shareclock::now();
        let mut shares = recs.to_vec();
        for r in &mut shares {
            r.mark = r.mark.as_ref().map(|m| m.moved(&now));
        }
        let f = ShareFile { version: 1, shares };
        let data = serde_json::to_vec_pretty(&f).map_err(std::io::Error::other)?;
        crate::server::write_atomic(&self.path, &data, 0o600)
    }

    #[cfg(unix)]
    pub(crate) fn hand_over(&self) -> Value {
        let taps = self.taps.lock();
        let of =
            |v: &Vec<Weak<ConnQueue>>| v.iter().filter_map(|c| Some(c.upgrade()?.id)).collect();
        let presence = self.presence.lock();
        let carry = self.carry.lock();
        crate::handover::soft::give(&Given {
            recs: self.recs.lock().clone(),
            presence: presence.iter().map(|(c, p)| (*c, p.clone())).collect(),
            taps: taps.iter().map(|(n, v)| (*n, of(v))).collect(),
            carry: carry.iter().map(|(n, b)| (*n, B64.encode(b))).collect(),
        })
    }

    /// `conns`: who is still connected.
    #[cfg(unix)]
    pub(crate) fn take_over(&self, given: &Value, conns: &[Arc<ConnQueue>]) {
        let Some(given) = crate::handover::soft::take::<Given>("shares", given) else {
            return;
        };
        let find = |id: u64| conns.iter().find(|c| c.id == id);
        *self.recs.lock() = given.recs;
        let there = given.presence.into_iter();
        *self.presence.lock() = there.filter(|(c, _)| find(*c).is_some()).collect();
        let taps = given.taps.into_iter().filter_map(|(pane, ids)| {
            let v: Vec<_> = ids
                .into_iter()
                .filter_map(find)
                .map(Arc::downgrade)
                .collect();
            (!v.is_empty()).then_some((pane, v))
        });
        let taps: HashMap<_, _> = taps.collect();
        self.any_taps.store(!taps.is_empty(), Ordering::Relaxed);
        *self.taps.lock() = taps;
        let carry = given.carry.into_iter();
        *self.carry.lock() = carry
            .filter_map(|(n, b)| Some((n, B64.decode(b).ok()?)))
            .collect();
    }

    /// Some share is still counting down.
    fn timed(&self) -> bool {
        let now = shareclock::now();
        let recs = self.recs.lock();
        recs.iter()
            .any(|r| r.mark.as_ref().is_some_and(|m| m.left(&now) > 0))
    }

    /// Save what is left of the shares that end, so the next server goes on from there.
    pub fn checkpoint(&self) {
        let recs = self.recs.lock();
        if recs.iter().any(|r| r.mark.is_some())
            && let Err(e) = self.save(&recs)
        {
            crate::log(&format!("shares.json: {e}"));
        }
    }

    /// The grant for a share token, if it is known and not expired. Constant-time on the hash.
    pub fn check(&self, token: &str) -> Option<Grant> {
        if !token.starts_with(TOKEN_PREFIX) || token.len() > 256 {
            return None;
        }
        let h = sha256_hex(token.as_bytes());
        let now = shareclock::now();
        let recs = self.recs.lock();
        let mut found = None;
        for r in recs.iter() {
            if ct_eq(r.hash.as_bytes(), h.as_bytes()) && r.live(&now) {
                found = Some(r.grant());
            }
        }
        found
    }

    /// The share still exists and has not expired.
    pub fn live(&self, id: &str) -> bool {
        let now = shareclock::now();
        self.recs.lock().iter().any(|r| r.id == id && r.live(&now))
    }

    /// Owner: mint a token. Returns (record, plaintext token).
    pub fn create(
        &self,
        role: Role,
        session: Option<String>,
        pane: Option<String>,
        label: Option<String>,
        expires_s: Option<u64>,
    ) -> std::io::Result<(ShareRec, String)> {
        let token = format!("{TOKEN_PREFIX}{}", random_hex(32)?);
        let at = shareclock::now();
        let now = at.wall_ms / 1000;
        let life = expires_s.map(|s| s.min(MAX_EXPIRY_S));
        let rec = ShareRec {
            id: random_hex(4)?,
            label,
            hash: sha256_hex(token.as_bytes()),
            role,
            session,
            pane,
            created_at: now,
            expires_at: life.map(|s| now.saturating_add(s)),
            mark: life.map(|s| Mark::new(s * 1000, &at)),
        };
        let mut recs = self.recs.lock();
        recs.push(rec.clone());
        if let Err(e) = self.save(&recs) {
            recs.pop();
            return Err(e);
        }
        drop(recs);
        if rec.mark.is_some() {
            self.timed_kick.notify_one();
        }
        Ok((rec, token))
    }

    pub fn list(&self) -> Vec<ShareRec> {
        self.recs.lock().clone()
    }

    /// Remove a share (by id or label). Returns the ids removed.
    pub fn revoke(&self, key: &str) -> std::io::Result<Vec<String>> {
        let mut recs = self.recs.lock();
        let gone: Vec<String> = recs
            .iter()
            .filter(|r| r.id == key || r.label.as_deref() == Some(key))
            .map(|r| r.id.clone())
            .collect();
        if gone.is_empty() {
            return Ok(gone);
        }
        let before = recs.clone();
        recs.retain(|r| !gone.contains(&r.id));
        if let Err(e) = self.save(&recs) {
            *recs = before;
            return Err(e);
        }
        Ok(gone)
    }

    /// Startup, after restore: remove shares whose pane or session is not in `m`. Pane and session
    /// ids are only unique within one model history; after `--no-restore` or a lost state file,
    /// numbering starts again at `p1`/`s1`, and a stale `--pane p1` token would reach whatever
    /// new pane got that number. Returns the ids removed.
    pub fn drop_stale(&self, m: &crate::server::Model) -> Vec<String> {
        let mut recs = self.recs.lock();
        let exists = |r: &ShareRec| match (&r.pane, &r.session) {
            (Some(p), _) => {
                lb_proto::model::pane_number(p).is_some_and(|n| m.panes.contains_key(&n))
            }
            (None, Some(s)) => m.sessions.iter().any(|x| x.id == *s),
            (None, None) => true,
        };
        let gone: Vec<String> = recs
            .iter()
            .filter(|r| !exists(r))
            .map(|r| r.id.clone())
            .collect();
        if !gone.is_empty() {
            recs.retain(|r| !gone.contains(&r.id));
            if let Err(e) = self.save(&recs) {
                crate::log(&format!("shares.json: {e}"));
            }
        }
        gone
    }

    /// Connection gone.
    pub fn forget_conn(&self, id: u64) {
        let had = self.presence.lock().remove(&id).is_some();
        if self.any_taps.load(Ordering::Relaxed) {
            let mut t = self.taps.lock();
            for v in t.values_mut() {
                v.retain(|w| w.upgrade().is_some_and(|c| c.id != id && !c.is_closed()));
            }
            t.retain(|_, v| !v.is_empty());
            self.any_taps.store(!t.is_empty(), Ordering::Relaxed);
        }
        let _ = had;
        self.presence_dirty.notify_one();
    }

    /// Input was written to `pane`: copy it to the connections tapping that pane.
    pub fn tap(&self, pane: u32, data: &[u8]) {
        if !self.any_taps.load(Ordering::Relaxed) || data.is_empty() {
            return;
        }
        let conns: Vec<Arc<ConnQueue>> = match self.taps.lock().get(&pane) {
            Some(v) => v.iter().filter_map(Weak::upgrade).collect(),
            None => return,
        };
        if conns.is_empty() {
            return;
        }
        let msg: Arc<str> = json!({ "event": "pane.input_tap",
            "data": { "pane": format!("p{pane}"), "data_b64": B64.encode(data) } })
        .to_string()
        .into();
        for c in conns {
            c.push_event(msg.clone(), false);
        }
    }

    /// Same as [`tap`] for base64 input (decoded only when someone is tapping).
    pub fn tap_b64(&self, pane: u32, b64: &str) {
        if self.any_taps.load(Ordering::Relaxed)
            && let Ok(d) = B64.decode(b64)
        {
            self.tap(pane, &d);
        }
    }
}

// ---------------------------------------------------------------- scope checks

/// May a connection with `g` see pane `num`?
pub fn pane_allowed(srv: &Server, g: &Grant, num: u32) -> bool {
    match &g.scope {
        Scope::All => srv.model.lock().panes.contains_key(&num),
        // In the model: a closed pane that can still be undone keeps its process, not its guests.
        Scope::Pane(p) => {
            lb_proto::model::pane_number(p) == Some(num)
                && srv.model.lock().panes.contains_key(&num)
        }
        Scope::Session(sid) => {
            let m = srv.model.lock();
            m.locate(&format!("p{num}"))
                .is_some_and(|(si, _)| m.sessions[si].id == *sid)
        }
    }
}

/// Binary input frame from `conn` for `pane`: allowed? Owner connections always are.
pub fn may_input(srv: &Server, conn: &ConnQueue, pane: u32) -> bool {
    match conn.grant.get() {
        None => true,
        Some(g) => {
            g.role == Role::Controller && srv.shares.live(&g.id) && pane_allowed(srv, g, pane)
        }
    }
}

/// The part of the state a grant may see. Pane scope shows only that pane's tab, with the layout
/// reduced to that pane.
pub fn filter_snapshot(g: &Grant, mut snap: StateSnapshot) -> StateSnapshot {
    match &g.scope {
        Scope::All => {}
        Scope::Session(sid) => snap.sessions.retain(|s| s.id == *sid),
        Scope::Pane(pid) => {
            snap.sessions.retain_mut(|s| {
                s.tabs.retain(|t| crate::layout::contains(&t.layout, pid));
                if let Some(t) = s.tabs.first_mut() {
                    t.layout = Node::Pane { pane: pid.clone() };
                    t.active_pane = Some(pid.clone());
                    t.zoomed = None;
                    s.active_tab = Some(t.id.clone());
                }
                !s.tabs.is_empty()
            });
        }
    }
    let mut keep = BTreeSet::new();
    for s in &snap.sessions {
        for t in &s.tabs {
            let mut v = Vec::new();
            crate::layout::leaves(&t.layout, &mut v);
            keep.extend(v);
        }
    }
    snap.panes.retain(|id, _| keep.contains(id));
    snap
}

/// The message to push for event `kind` to a scoped connection, or None to withhold it.
pub fn scoped_event(srv: &Server, g: &Grant, kind: &str, data: &Value) -> Option<Arc<str>> {
    match kind {
        "state.changed" => {
            let snap: StateSnapshot = serde_json::from_value(data.clone()).ok()?;
            let f = filter_snapshot(g, snap);
            Some(json!({ "event": kind, "data": f }).to_string().into())
        }
        "pane.status" | "pane.title" | "pane.cwd" | "pane.exited" | "pane.bell"
        | "pane.attention" | "notify" => {
            let num = data
                .get("pane")
                .and_then(Value::as_str)
                .and_then(lb_proto::model::pane_number)?;
            pane_allowed(srv, g, num)
                .then(|| json!({ "event": kind, "data": data }).to_string().into())
        }
        // Clipboard, config, UI prompts, input taps and everything new: owner only.
        _ => None,
    }
}

/// Methods a scoped connection may call. Anything else is refused.
fn scoped_method(method: &str) -> Option<&'static str> {
    Some(match method {
        "api.list" => "free",
        "server.info" | "state.get" | "presence.list" | "presence.set" | "attention.list" => {
            "local"
        }
        "conn.binary" | "conn.flow" | "events.subscribe" => "free",
        "pane.attach" | "pane.lines" | "pane.detach" | "pane.capture" | "pane.blocks" | "wait" => {
            "read"
        }
        "pane.resize" => "resize",
        // Typing, by another name.
        "pane.input" | "attention.answer" => "input",
        _ => return None,
    })
}

/// A request from a connection that authenticated with a share token.
pub async fn handle_scoped(
    srv: &Arc<Server>,
    conn: &Arc<ConnQueue>,
    g: &Grant,
    bytes: &[u8],
    pass: Pass,
) {
    let mut req: Request = match serde_json::from_slice(bytes) {
        Ok(r) => r,
        Err(e) => {
            respond(conn, 0, Err(ApiErr::bad(format!("bad request: {e}"))));
            return;
        }
    };
    let id = req.id;
    if !srv.shares.live(&g.id) {
        respond(
            conn,
            id,
            Err(unauthorized("share token revoked or expired")),
        );
        srv.drop_conn(conn);
        return;
    }
    let Some(kind) = scoped_method(&req.method) else {
        respond(
            conn,
            id,
            Err(unauthorized(format!(
                "a {} share token cannot call {}",
                g.role.as_str(),
                req.method
            ))),
        );
        return;
    };
    if matches!(kind, "read" | "resize" | "input") {
        let target = req
            .params
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("");
        let num = match srv.resolve(target) {
            Ok(n) if pane_allowed(srv, g, n) => n,
            // Same answer for "missing" and "not yours": no probing for pane ids.
            _ => {
                respond(
                    conn,
                    id,
                    Err(ApiErr::not_found(format!("no pane {target}"))),
                );
                return;
            }
        };
        if kind == "input" && g.role != Role::Controller {
            respond(
                conn,
                id,
                Err(unauthorized("a viewer share token cannot send input")),
            );
            return;
        }
        if kind == "resize" {
            // Guests never resize the owner's pane; answer success so attach clients carry on.
            respond(
                conn,
                id,
                Ok(json!({ "resized": false, "reason": "shared pane" })),
            );
            return;
        }
        // Pin the target to the checked pane (a label could move in between).
        if let Some(o) = req.params.as_object_mut() {
            o.insert("target".into(), json!(format!("p{num}")));
        }
    }
    if kind == "local" {
        let r = match req.method.as_str() {
            "server.info" => Ok(json!({
                "version": lb_proto::VERSION,
                "hostname": srv.hostname,
                "role": g.role.as_str(),
                "label": g.label,
            })),
            "state.get" => {
                srv.redate();
                let snap = srv.model.lock().snapshot();
                let mut v = json!(filter_snapshot(g, snap));
                v["now"] = json!(crate::server::now_s());
                Ok(v)
            }
            "attention.list" => Ok(crate::attention::list(srv, &req.params, Some(g))),
            m => call(srv, Some(conn), m, &req.params).await,
        };
        respond(conn, id, r);
        return;
    }
    crate::api::handle(srv, conn, req, pass).await;
}

// ---------------------------------------------------------------- methods

fn clean_name(s: &str) -> Option<String> {
    let c: String = lb_term::clean_text(s).chars().take(MAX_NAME).collect();
    let c = c.trim().to_string();
    (!c.is_empty()).then_some(c)
}

/// `presence.*`, `share.*`, `pane.tap`, `pane.feed`. Scoped connections only reach `presence.*`.
pub async fn call(
    srv: &Arc<Server>,
    conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: &Value,
) -> ApiResult<Value> {
    let grant = conn.and_then(|c| c.grant.get());
    if grant.is_some() && !method.starts_with("presence.") {
        return Err(unauthorized(format!("share tokens cannot call {method}")));
    }
    match method {
        "presence.set" => {
            let c = conn.ok_or_else(|| ApiErr::bad("needs a connection"))?;
            let mut pr = srv.shares.presence.lock();
            let e = pr.entry(c.id).or_default();
            if let Some(n) = p.get("name").and_then(Value::as_str) {
                e.name = clean_name(n);
            }
            if let Some(f) = p.get("focus") {
                e.focus = match f.as_str() {
                    Some(t) => {
                        let num = srv.resolve(t)?;
                        if let Some(g) = grant
                            && !pane_allowed(srv, g, num)
                        {
                            return Err(ApiErr::not_found(format!("no pane {t}")));
                        }
                        Some(format!("p{num}"))
                    }
                    None => None,
                };
            }
            if let Some(cur) = p.get("cursor") {
                e.cursor = cur.as_array().and_then(|a| {
                    let x = a.first()?.as_u64()?.min(u16::MAX as u64) as u16;
                    let y = a.get(1)?.as_u64()?.min(u16::MAX as u64) as u16;
                    Some([x, y])
                });
            }
            drop(pr);
            srv.shares.presence_dirty.notify_one();
            Ok(json!({ "conn": c.id }))
        }
        "presence.list" => Ok(json!({ "clients": presence_list(srv, grant) })),
        "share.create" => {
            let role = if p.get("read_only").and_then(Value::as_bool).unwrap_or(false) {
                Role::Viewer
            } else {
                Role::Controller
            };
            let (session, pane) = {
                let m = srv.model.lock();
                let pane = match p.get("pane").and_then(Value::as_str) {
                    Some(t) => Some(format!(
                        "p{}",
                        m.resolve(t)
                            .ok_or_else(|| ApiErr::not_found(format!("no pane {t}")))?
                    )),
                    None => None,
                };
                let session = match p.get("session").and_then(Value::as_str) {
                    Some(s) => Some(
                        m.find_session(s)
                            .map(|i| m.sessions[i].id.clone())
                            .ok_or_else(|| ApiErr::not_found(format!("no session {s}")))?,
                    ),
                    None => None,
                };
                if pane.is_some() && session.is_some() {
                    return Err(ApiErr::bad("give a session or a pane, not both"));
                }
                (session, pane)
            };
            let expires = p.get("expires_s").and_then(Value::as_u64);
            if expires == Some(0) {
                return Err(ApiErr::bad("expires_s must be positive"));
            }
            let label = p.get("label").and_then(Value::as_str).and_then(clean_name);
            let (rec, token) = srv
                .shares
                .create(role, session, pane, label, expires)
                .map_err(|e| ApiErr::internal(format!("shares.json: {e}")))?;
            let mut v = share_json(srv, &rec);
            v["token"] = json!(token);
            v["port"] = json!(srv.port.load(Ordering::Relaxed));
            v["web_hosts"] = json!(srv.hosts.list());
            Ok(v)
        }
        "share.hosts" => Ok(json!({
            "hosts": srv.hosts.list(),
            "port": srv.port.load(Ordering::Relaxed),
        })),
        "share.host_add" => {
            let given = p
                .get("host")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiErr::bad("missing `host`"))?;
            let host = srv.hosts.add(given).map_err(|e| match e {
                crate::hosts::AddError::Bad(m) => ApiErr::bad(m),
                crate::hosts::AddError::Io(e) => ApiErr::internal(format!("web-hosts.json: {e}")),
            })?;
            crate::log(&format!("web: allowed the proxy name {host}"));
            Ok(json!({ "host": host, "hosts": srv.hosts.list() }))
        }
        "share.host_remove" => {
            let given = p
                .get("host")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiErr::bad("missing `host`"))?;
            let (host, saved) = srv
                .hosts
                .remove(given)
                .ok_or_else(|| ApiErr::not_found(format!("{given} is not on the list")))?;
            let closed = close_gone_hosts(srv);
            crate::log(&format!("web: removed the proxy name {host}"));
            saved.map_err(|e| {
                ApiErr::internal(format!(
                    "{host} is refused now, but the list could not be saved ({e}): it comes back \
                     when the server restarts"
                ))
            })?;
            Ok(json!({ "host": host, "hosts": srv.hosts.list(), "closed": closed }))
        }
        "share.list" => {
            let list: Vec<Value> = srv
                .shares
                .list()
                .iter()
                .map(|r| share_json(srv, r))
                .collect();
            Ok(json!({ "shares": list }))
        }
        "share.revoke" => {
            let key = p
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiErr::bad("missing `id`"))?;
            let gone = srv
                .shares
                .revoke(key)
                .map_err(|e| ApiErr::internal(format!("shares.json: {e}")))?;
            if gone.is_empty() {
                return Err(ApiErr::not_found(format!("no share {key}")));
            }
            let closed = close_dead(srv);
            Ok(json!({ "revoked": gone, "closed": closed }))
        }
        "pane.tap" => {
            let c = conn.ok_or_else(|| ApiErr::bad("needs a connection"))?;
            let num = srv.resolve(p.get("target").and_then(Value::as_str).unwrap_or(""))?;
            let on = p.get("on").and_then(Value::as_bool).unwrap_or(true);
            let mut t = srv.shares.taps.lock();
            let v = t.entry(num).or_default();
            v.retain(|w| w.upgrade().is_some_and(|x| x.id != c.id && !x.is_closed()));
            if on {
                v.push(Arc::downgrade(c));
            }
            t.retain(|_, v| !v.is_empty());
            srv.shares.any_taps.store(!t.is_empty(), Ordering::Relaxed);
            Ok(json!({ "tapping": on }))
        }
        "pane.feed" => {
            let num = srv.resolve(p.get("target").and_then(Value::as_str).unwrap_or(""))?;
            let raw = match (
                p.get("data").and_then(Value::as_str),
                p.get("data_b64").and_then(Value::as_str),
            ) {
                (Some(d), _) => d.as_bytes().to_vec(),
                (None, Some(b)) => B64.decode(b).map_err(|_| ApiErr::bad("bad base64"))?,
                _ => return Err(ApiErr::bad("missing `data` or `data_b64`")),
            };
            let flush = p.get("flush").and_then(Value::as_bool).unwrap_or(false);
            let rt = srv.terminal(num)?;
            let clean = {
                let mut carry = srv.shares.carry.lock();
                let mut held = carry.remove(&num).unwrap_or_default();
                let clean = feed_chunk(&mut held, &raw, flush);
                if !held.is_empty() {
                    carry.insert(num, held);
                }
                clean
            };
            if !clean.is_empty() {
                rt.inject(&clean);
            }
            Ok(json!({ "written": clean.len() }))
        }
        _ => Err(ApiErr::not_found(format!("unknown method {method}"))),
    }
}

fn share_json(srv: &Server, r: &ShareRec) -> Value {
    let connected = srv
        .conns
        .lock()
        .iter()
        .filter(|c| !c.away.load(Ordering::Relaxed))
        .filter(|c| c.grant.get().is_some_and(|g| g.id == r.id))
        .count();
    json!({
        "id": r.id,
        "label": r.label,
        "role": r.role.as_str(),
        "session": r.session,
        "pane": r.pane,
        "created_at": r.created_at,
        "expires_at": r.expires_at,
        "expired": !r.live(&shareclock::now()),
        "connected": connected,
    })
}

/// One `pane.feed` call: `carry` (bytes held back by the previous call) plus `raw`, cut after the
/// last complete sequence (everything with `flush`) and sanitized. The incomplete rest is left in
/// `carry` (dropped when it outgrows [`MAX_CARRY`]). Fuzzed as `feed_split`.
pub fn feed_chunk(carry: &mut Vec<u8>, raw: &[u8], flush: bool) -> Vec<u8> {
    let mut buf = std::mem::take(carry);
    buf.extend_from_slice(raw);
    let cut = if flush {
        buf.len()
    } else {
        complete_prefix(&buf)
    };
    let tail = buf.split_off(cut);
    if tail.len() <= MAX_CARRY {
        *carry = tail;
    }
    crate::tree::sanitize_snapshot(&buf)
}

/// Length of the prefix of `buf` that ends outside any escape sequence, and outside a
/// UTF-8 character; the rest waits for the next `pane.feed`.
pub fn complete_prefix(buf: &[u8]) -> usize {
    let n = buf.len();
    // Incomplete UTF-8 at the end.
    let mut end = n;
    let back = n.saturating_sub(3);
    for i in (back..n).rev() {
        let b = buf[i];
        if b & 0xC0 == 0x80 {
            continue;
        }
        let need = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        if n - i < need {
            end = i;
        }
        break;
    }
    // An escape sequence still open at the end.
    let window = end.saturating_sub(MAX_CARRY);
    let Some(e) = buf[window..end]
        .iter()
        .rposition(|&b| b == 0x1b)
        .map(|i| i + window)
    else {
        return end;
    };
    let rest = &buf[e + 1..end];
    let Some(&k) = rest.first() else {
        return e;
    };
    let open = match k {
        b'[' => !rest[1..].iter().any(|b| (0x40..=0x7e).contains(b)),
        b']' => !rest[1..].contains(&0x07),
        // DCS/SOS/PM/APC end with ESC \, and e is the last ESC: still open.
        b'P' | b'X' | b'^' | b'_' => true,
        b'(' | b')' | b'*' | b'+' => rest.len() < 2,
        _ => false,
    };
    if open { e } else { end }
}

// ---------------------------------------------------------------- presence

fn role_of(c: &ConnQueue) -> &'static str {
    c.grant.get().map_or("owner", |g| g.role.as_str())
}

/// Clients that called `presence.set` or have panes attached, without the pages that went silent
/// ([`page_beat`]). Filtered for a scoped viewer.
fn presence_list(srv: &Server, view: Option<&Grant>) -> Vec<Value> {
    let conns: Vec<Arc<ConnQueue>> = srv.conns.lock().clone();
    let pr = srv.shares.presence.lock().clone();
    let mut out = Vec::new();
    for c in conns {
        if c.is_closed() || c.away.load(Ordering::Relaxed) {
            continue;
        }
        let mut panes: Vec<u32> = c.attached.lock().iter().copied().collect();
        panes.sort_unstable();
        let p = pr.get(&c.id);
        if p.is_none() && panes.is_empty() {
            continue;
        }
        let mut focus = p.and_then(|p| p.focus.clone());
        if let Some(g) = view {
            panes.retain(|n| pane_allowed(srv, g, *n));
            if focus
                .as_deref()
                .and_then(lb_proto::model::pane_number)
                .is_some_and(|n| !pane_allowed(srv, g, n))
            {
                focus = None;
            }
            if panes.is_empty() && focus.is_none() {
                continue;
            }
        }
        let label = c.grant.get().and_then(|g| g.label.clone());
        let name = p
            .and_then(|p| p.name.clone())
            .or_else(|| label.clone())
            .unwrap_or_else(|| role_of(&c).to_string());
        out.push(json!({
            "conn": c.id,
            "name": name,
            "role": role_of(&c),
            "label": label,
            "panes": panes.iter().map(|n| format!("p{n}")).collect::<Vec<_>>(),
            "focus": focus,
            "cursor": p.and_then(|p| p.cursor),
        }));
    }
    out
}

/// Broadcast `presence` after changes, at most every 50 ms.
pub async fn presence_broadcaster(srv: Arc<Server>) {
    let mut last = std::time::Instant::now() - Duration::from_secs(1);
    let mut sent_empty = true;
    loop {
        srv.shares.presence_dirty.notified().await;
        let gap = Duration::from_millis(50);
        if last.elapsed() < gap {
            tokio::time::sleep(gap - last.elapsed()).await;
        }
        last = std::time::Instant::now();
        let _pass = srv.gate.enter("telling who is here").await;
        let targets: Vec<Arc<ConnQueue>> = srv
            .conns
            .lock()
            .iter()
            .filter(|c| c.wants("presence").is_some())
            .cloned()
            .collect();
        if targets.is_empty() {
            continue;
        }
        let full = presence_list(&srv, None);
        if full.is_empty() && sent_empty {
            // Nothing new to say.
            continue;
        }
        sent_empty = full.is_empty();
        let owner_msg: Arc<str> = json!({ "event": "presence", "data": { "clients": full } })
            .to_string()
            .into();
        for c in targets {
            match c.grant.get() {
                None => c.push_event(owner_msg.clone(), false),
                Some(g) => {
                    let mine = presence_list(&srv, Some(g));
                    c.push_event(
                        json!({ "event": "presence", "data": { "clients": mine } })
                            .to_string()
                            .into(),
                        false,
                    );
                }
            }
        }
    }
}

/// Close connections whose share was revoked or expired. Returns how many.
pub fn close_dead(srv: &Server) -> usize {
    let dead: Vec<Arc<ConnQueue>> = srv
        .conns
        .lock()
        .iter()
        .filter(|c| c.grant.get().is_some_and(|g| !srv.shares.live(&g.id)))
        .cloned()
        .collect();
    for c in &dead {
        srv.drop_conn(c);
    }
    dead.len()
}

/// Close connections that came in by a proxy name that is no longer allowed.
pub fn close_gone_hosts(srv: &Server) -> usize {
    let gone: Vec<Arc<ConnQueue>> = srv
        .conns
        .lock()
        .iter()
        .filter(|c| c.via.get().is_some_and(|h| !srv.hosts.has(h)))
        .cloned()
        .collect();
    for c in &gone {
        srv.drop_conn(c);
    }
    gone.len()
}

/// Every second: cut off expired shares.
pub async fn reaper(srv: Arc<Server>) {
    loop {
        // Idle (no share-token connection): sleep until one authenticates.
        let any = srv.conns.lock().iter().any(|c| c.grant.get().is_some());
        if !any {
            srv.shares.reaper_kick.notified().await;
            continue;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _pass = srv.gate.enter("closing what is no longer shared").await;
        let n = close_dead(&srv);
        if n > 0 {
            crate::log(&format!(
                "share: closed {n} connection(s) with an expired token"
            ));
        }
    }
}

/// How often a page is pinged.
const PING: Duration = Duration::from_secs(15);

/// A phone that sleeps, or walks out of its network, leaves its connection open: TCP notices after
/// a quarter of an hour at best, and until then it stood in the presence list. So pages are pinged
/// while there are any. After 40 s without a sign of life one is taken off the list, and is back
/// with its next one; after five minutes its connection is closed (the page makes a new one).
pub async fn page_beat(srv: Arc<Server>) {
    // For tests; the other times go with it.
    let ping = std::env::var("LADYBIRD_PAGE_PING_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(PING, |ms: u64| Duration::from_millis(ms.max(10)));
    loop {
        let pages: Vec<(Arc<ConnQueue>, Duration)> = srv
            .conns
            .lock()
            .iter()
            .filter_map(|c| Some((c.clone(), c.silent()?)))
            .collect();
        if pages.is_empty() {
            srv.shares.beat_kick.notified().await;
        }
        for (c, silent) in pages {
            if silent > ping * 20 {
                crate::log(&format!("client {}: closed, the page is gone", c.id));
                srv.drop_conn(&c);
                continue;
            }
            if silent > ping * 8 / 3 && !c.away.swap(true, Ordering::Relaxed) {
                srv.shares.presence_dirty.notify_one();
            }
            c.ping();
        }
        tokio::time::sleep(ping).await;
    }
}

/// While a share is counting down, save what is left every five minutes: a server that is killed, or
/// a computer that loses power, then loses at most that much of the count. No timer otherwise.
pub async fn keep_time(srv: Arc<Server>) {
    loop {
        if !srv.shares.timed() {
            srv.shares.timed_kick.notified().await;
            continue;
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
        let s = srv.clone();
        let pass = srv
            .gate
            .enter_unhurried("saving how long shares last")
            .await;
        let save = move || {
            let _pass = pass;
            s.shares.checkpoint();
        };
        if let Err(e) = tokio::task::spawn_blocking(save).await {
            crate::log(&format!("shares.json: {e}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::now_s;

    #[test]
    fn prefix_holds_back_open_sequences() {
        assert_eq!(complete_prefix(b"hello"), 5);
        assert_eq!(complete_prefix(b"ab\x1b"), 2);
        assert_eq!(complete_prefix(b"ab\x1b[3"), 2);
        assert_eq!(complete_prefix(b"ab\x1b[31m"), 7);
        assert_eq!(complete_prefix(b"ab\x1b]0;tit"), 2);
        assert_eq!(complete_prefix(b"ab\x1b]0;t\x07c"), 9);
        assert_eq!(complete_prefix(b"ab\x1b]0;t\x1b\\c"), 10);
        assert_eq!(complete_prefix(b"ab\x1bPq"), 2);
        assert_eq!(complete_prefix(b"ab\x1b("), 2);
        assert_eq!(complete_prefix(b"ab\x1b(B"), 5);
        // Split UTF-8: "한" is ED 95 9C.
        assert_eq!(complete_prefix(b"x\xed\x95"), 1);
        assert_eq!(complete_prefix(b"x\xed\x95\x9c"), 4);
    }

    #[test]
    fn hashes_and_compare() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(ct_eq(b"ab", b"ab"));
        assert!(!ct_eq(b"ab", b"ac"));
        assert!(!ct_eq(b"", b""));
    }

    #[test]
    fn store_roundtrip_expiry_and_revoke() {
        let dir = lb_common::testdir::TestDir::new("share");
        let s = Shares::load(&dir);
        let (rec, tok) = s
            .create(
                Role::Viewer,
                Some("s1".into()),
                None,
                Some("alice".into()),
                None,
            )
            .unwrap();
        assert!(tok.starts_with(TOKEN_PREFIX));
        let raw = std::fs::read_to_string(dir.join("shares.json")).unwrap();
        assert!(!raw.contains(&tok), "plaintext token stored");
        assert!(raw.contains(&rec.hash));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("shares.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let g = s.check(&tok).unwrap();
        assert_eq!(g.scope, Scope::Session("s1".into()));
        assert!(s.check("lbs_nope").is_none());
        // Reload from disk.
        let s2 = Shares::load(&dir);
        assert!(s2.check(&tok).is_some());
        // Expired.
        s2.recs.lock()[0].expires_at = Some(now_s() - 1);
        assert!(s2.check(&tok).is_none());
        assert!(!s2.live(&rec.id));
        // The clock set back an hour: still over when its time is up, in this server and in the
        // next one, and a share without an end is not touched by any of it.
        let (short, _) = s.create(Role::Viewer, None, None, None, Some(600)).unwrap();
        let now = shareclock::now();
        let later = |wall_s: i64, up_s: u64| Reading {
            wall_ms: now.wall_ms.saturating_add_signed(wall_s * 1000),
            up_ms: now.up_ms + up_s * 1000,
            boot: now.boot.clone(),
        };
        assert!(short.live(&later(-3600, 0)));
        assert!(!short.live(&later(-3600, 601)));
        let stored = Shares::load(&dir).list();
        let next = stored.iter().find(|r| r.id == short.id).unwrap();
        assert!(next.mark.is_some(), "stored");
        assert!(next.live(&later(-3600, 590)));
        assert!(!next.live(&later(-3600, 601)));
        // The computer restarted with its clock set back: refused until it is right again.
        let boot = |wall_s, up_s: u64| Reading {
            boot: "another start".into(),
            up_ms: up_s * 1000,
            ..later(wall_s, 0)
        };
        assert!(!next.live(&boot(-3600, 5)));
        assert!(next.live(&boot(60, 5)));
        assert!(!next.live(&boot(60, 601)));
        // The clock moved on: the computer's clock ends it.
        assert!(!short.live(&later(601, 0)));
        assert!(rec.live(&later(-3600, 1 << 30)));
        // A file from before 0.7.1 has no second clock: at most what the share was made for.
        let mut old: ShareRec = serde_json::from_value(json!({
            "id": "o", "hash": "h", "role": "viewer",
            "created_at": now_s(), "expires_at": now_s() + 600,
        }))
        .unwrap();
        old.arm(&later(-3600, 0));
        assert!(old.live(&later(-3600, 590)));
        assert!(!old.live(&later(-3600, 601)));
        // Revoke by label.
        assert_eq!(s.revoke("alice").unwrap(), vec![rec.id.clone()]);
        assert!(s.check(&tok).is_none());
    }
}
