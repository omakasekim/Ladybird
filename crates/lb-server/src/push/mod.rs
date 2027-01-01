//! Alerts on a phone when a pane waits for an answer (docs/web.md, "Alerts on the phone").
//!
//! Off until the owner turns them on in the page of a device: without a device nothing here ever runs. A browser
//! gives the page an address at the service of its maker and two keys. The server sends there itself, and only
//! the browser can read what it sends ([`crypt`]); the service sees that something was sent, when, and from
//! where. What it says is which pane waits, and what the pane asks only for a device whose owner wants that.
//!
//! [`Plan`] decides when: not for a question that is answered at once, not while somebody types at this
//! computer, and not more than once a minute.

mod crypt;
mod post;

use crate::conn::ConnQueue;
use crate::server::{ApiErr, ApiResult, Server, now_s};
use crypt::{Reader, Sender};
use lb_proto::model::{Agent, Need, pane_number};
use parking_lot::Mutex;
use post::{Answer, Post, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub const METHODS: &[(&str, &str, &str)] = &[
    (
        "push.status",
        "Devices that get an alert when a pane waits, and how the last one went; `this`: the one that was asked for",
        r#"{"device?":"id, or the address the browser gave"}"#,
    ),
    (
        "push.key",
        "The public key of this server, which a browser wants before it subscribes",
        "{}",
    ),
    (
        "push.subscribe",
        "Alert a browser when a pane waits for an answer; `details`: with the question. The same address again changes it",
        r#"{"endpoint":"https address the browser gave","p256dh":"string","auth":"string","name?":"string","details?":"bool (default false)","lang?":"en|ko"}"#,
    ),
    (
        "push.unsubscribe",
        "No more alerts for a device",
        r#"{"device":"id, or the address the browser gave"}"#,
    ),
    (
        "push.test",
        "Send an alert to a device now; answers how it went",
        r#"{"device":"id, or the address the browser gave"}"#,
    ),
];

const FILE: &str = "push.json";
/// More than anyone carries.
const MAX_DEVICES: usize = 16;
const MAX_NAME: usize = 40;

#[derive(Clone, Copy)]
struct Times {
    /// A pane has to wait so long: most questions that are answered at the computer are answered by then.
    waited: Duration,
    /// Somebody who typed so recently sits at the computer.
    typed: Duration,
    /// Between two alerts. What began to wait meanwhile is in the next one.
    gap: Duration,
}

const TIMES: Times = Times {
    waited: Duration::from_secs(8),
    typed: Duration::from_secs(30),
    gap: Duration::from_secs(60),
};
/// Panes that are named in one alert.
const NAMED: usize = 4;
/// Of a question, in characters.
const MAX_ASK: usize = 120;
/// How long a service keeps an alert for a phone that is off, in seconds. Later it is no news.
const TTL: &str = "1800";
/// When something goes wrong on the way, it is tried again after these.
const AGAIN: [Duration; 2] = [Duration::from_secs(10), Duration::from_secs(60)];
/// A service that wants to be left alone for longer than this gets no other try.
const LATEST: Duration = Duration::from_secs(300);
/// A signature is good for 12 hours, which is half of what services take, and is made again after one.
const SIGNED_FOR: Duration = Duration::from_secs(12 * 3600);
const SIGN_AGAIN: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Lang {
    #[default]
    En,
    Ko,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    endpoint: String,
    p256dh: String,
    auth: String,
    /// The alert says what the pane asks.
    #[serde(default)]
    details: bool,
    #[serde(default)]
    lang: Lang,
    since: u64,
}

impl Device {
    /// What is needed to send; None when something in it is wrong.
    fn parts(&self) -> Option<(Url, Reader, &'static str)> {
        let url = Url::parse(&self.endpoint)?;
        let who = post::service(&url.host)?;
        Some((url, Reader::new(&self.p256dh, &self.auth)?, who))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct PushFile {
    version: u32,
    /// PKCS#8, base64.
    key: String,
    devices: Vec<Device>,
}

/// How the last alert for a device went.
#[derive(Clone, Debug, Serialize)]
struct Last {
    at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Default)]
struct State {
    sender: Option<Arc<Sender>>,
    /// The key as it stands in the file.
    key: String,
    devices: Vec<Device>,
    last: HashMap<String, Last>,
    /// Signatures by service.
    signed: HashMap<String, (Instant, String)>,
    /// Made when it is needed first: it reads the certificates of the system.
    post: Option<Arc<Post>>,
    typed: Option<Instant>,
}

pub struct Push {
    path: PathBuf,
    st: Mutex<State>,
    /// There is a device.
    on: AtomicBool,
    kick: Notify,
    times: Times,
}

impl Push {
    /// Read the devices. A damaged file is closed, not guessed at.
    pub fn load(home: &Path) -> Push {
        let path = home.join(FILE);
        let mut st = State::default();
        match std::fs::read(&path) {
            Ok(b) => match read(&b) {
                Ok((sender, f)) => {
                    st.sender = Some(Arc::new(sender));
                    st.key = f.key;
                    st.devices = f.devices;
                }
                Err(e) => {
                    let kept = crate::journal::set_aside(home, FILE);
                    crate::log(&format!(
                        "{FILE} is damaged ({e}), so no device gets alerts; kept as {}",
                        kept.as_deref().unwrap_or(FILE)
                    ));
                }
            },
            // Not a directory: the home of a rehearsal (handover), where nothing can be.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(e) => crate::log(&format!("{FILE}: {e}; no device gets alerts")),
        }
        Push {
            path,
            on: AtomicBool::new(!st.devices.is_empty()),
            st: Mutex::new(st),
            kick: Notify::new(),
            times: TIMES,
        }
    }

    /// A pane waits, or does no longer.
    pub fn poke(&self) {
        if self.on.load(Ordering::Relaxed) {
            self.kick.notify_one();
        }
    }

    /// Somebody typed at this computer, or in the page.
    pub fn typed(&self) {
        if self.on.load(Ordering::Relaxed) {
            self.st.lock().typed = Some(Instant::now());
        }
    }

    /// The caller holds the lock; what is in `st` after this is what is in the file.
    fn save(&self, key: &str, devices: &[Device]) -> ApiResult<()> {
        let f = PushFile {
            version: 1,
            key: key.into(),
            devices: devices.to_vec(),
        };
        serde_json::to_vec_pretty(&f)
            .map_err(std::io::Error::other)
            .and_then(|data| crate::server::write_atomic(&self.path, &data, 0o600))
            .map_err(|e| ApiErr::internal(format!("{FILE}: {e}")))
    }

    /// The public key. It is made when somebody asks for it first.
    fn key(&self) -> ApiResult<String> {
        let mut st = self.st.lock();
        if let Some(s) = &st.sender {
            return Ok(s.public());
        }
        let broken = || ApiErr::internal("cannot make a key for alerts");
        let pkcs8 = Sender::generate().map_err(|_| broken())?;
        let sender = Sender::from_pkcs8(&pkcs8).ok_or_else(broken)?;
        let key = encode(&pkcs8);
        self.save(&key, &[])?;
        let public = sender.public();
        st.sender = Some(Arc::new(sender));
        st.key = key;
        Ok(public)
    }

    fn subscribe(&self, d: Device) -> ApiResult<Value> {
        let Some((.., who)) = d.parts() else {
            return Err(ApiErr::bad(
                "alerts only go to the services of Apple, Google, Mozilla and Microsoft, and this is not an \
                 address there with the keys of a browser",
            ));
        };
        let mut st = self.st.lock();
        if st.sender.is_none() {
            return Err(ApiErr::conflict(
                "this server has another key now: turn the alerts on again",
            ));
        }
        let mut devices = st.devices.clone();
        let d = if let Some(old) = devices.iter_mut().find(|x| x.endpoint == d.endpoint) {
            let (id, since) = (std::mem::take(&mut old.id), old.since);
            *old = Device { id, since, ..d };
            old.clone()
        } else if devices.len() >= MAX_DEVICES {
            return Err(ApiErr::bad(format!(
                "at most {MAX_DEVICES} devices get alerts; remove one first"
            )));
        } else {
            let used = |n: &u32| devices.iter().any(|x| x.id == format!("d{n}"));
            let id = (1..).find(|n| !used(n)).unwrap_or_default();
            let d = Device {
                id: format!("d{id}"),
                ..d
            };
            devices.push(d.clone());
            d
        };
        self.save(&st.key, &devices)?;
        st.devices = devices;
        st.last.remove(&d.id);
        self.on.store(true, Ordering::Relaxed);
        drop(st);
        crate::log(&format!("alerts: on for {} by way of {who}", d.id));
        Ok(shown(&d, None))
    }

    /// Its id or its address. When the file cannot be written it is gone all the same (until a restart).
    fn remove(&self, device: &str) -> Option<(Device, ApiResult<()>)> {
        let mut st = self.st.lock();
        let i = position(&st.devices, device)?;
        let d = st.devices.remove(i);
        st.last.remove(&d.id);
        self.on.store(!st.devices.is_empty(), Ordering::Relaxed);
        let saved = self.save(&st.key, &st.devices);
        Some((d, saved))
    }

    fn find(&self, device: &str) -> ApiResult<Device> {
        let st = self.st.lock();
        position(&st.devices, device)
            .map(|i| st.devices[i].clone())
            .ok_or_else(|| ApiErr::not_found(format!("no device {device} gets alerts")))
    }

    fn status(&self, device: Option<&str>) -> Value {
        let st = self.st.lock();
        let all = st.devices.iter().map(|d| shown(d, st.last.get(&d.id)));
        let this = device.and_then(|d| position(&st.devices, d));
        let this = this.map(|i| &st.devices[i].id);
        json!({ "devices": all.collect::<Vec<_>>(), "this": this })
    }

    /// Everything that goes into a request but the text.
    fn ready(&self, origin: &str) -> Result<(Arc<Post>, String), String> {
        let mut st = self.st.lock();
        let post = match &st.post {
            Some(p) => p.clone(),
            None => st.post.insert(Arc::new(Post::new()?)).clone(),
        };
        if let Some((at, sign)) = st.signed.get(origin)
            && at.elapsed() < SIGN_AGAIN
        {
            return Ok((post, sign.clone()));
        }
        let sender = st.sender.clone().ok_or("there is no key")?;
        let until = now_s() + SIGNED_FOR.as_secs();
        let sign = sender
            .authorization(origin, until)
            .map_err(|_| "cannot sign")?;
        st.signed
            .insert(origin.into(), (Instant::now(), sign.clone()));
        Ok((post, sign))
    }

    /// Send once. `Err` is for the owner to read.
    async fn send(&self, d: &Device, text: &[u8]) -> Result<(), Failed> {
        let (url, reader, _) = d.parts().ok_or(Failed::for_good("its address is wrong"))?;
        let (post, sign) = self.ready(&url.origin()).map_err(Failed::For)?;
        let body =
            crypt::seal(&reader, text).map_err(|_| Failed::for_good("its keys are wrong"))?;
        let headers = [
            ("TTL", TTL),
            ("Urgency", "high"),
            // One that has not arrived yet is replaced by the next.
            ("Topic", "ladybird-waits"),
            ("Content-Encoding", "aes128gcm"),
            ("Content-Type", "application/octet-stream"),
            ("Authorization", &sign),
        ];
        let answer = post.send(&url, &headers, &body).await;
        judge(answer.map_err(Failed::Now)?, &url.host)
    }

    /// Keep how it went. A browser that has ended its subscription is no device any more.
    fn note(&self, d: &Device, r: &Result<(), Failed>) {
        if matches!(r, Err(Failed::Gone)) {
            crate::log(&format!("alerts: {} ended its subscription", d.id));
            let same = self.find(&d.id).is_ok_and(|x| x.endpoint == d.endpoint);
            if same && let Some((_, Err(e))) = self.remove(&d.id) {
                crate::log(&format!("alerts: {}", e.message));
            }
            return;
        }
        let last = Last {
            at: now_s(),
            error: r.as_ref().err().map(Failed::text),
        };
        if let Some(e) = &last.error {
            crate::log(&format!("alerts: {} got none: {e}", d.id));
        }
        let mut st = self.st.lock();
        if st.devices.iter().any(|x| x.id == d.id) {
            st.last.insert(d.id.clone(), last);
        }
    }
}

fn encode(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn read(b: &[u8]) -> Result<(Sender, PushFile), String> {
    use base64::Engine as _;
    let mut f: PushFile = serde_json::from_slice(b).map_err(|e| e.to_string())?;
    let key = base64::engine::general_purpose::STANDARD.decode(&f.key);
    let sender = key.ok().and_then(|k| Sender::from_pkcs8(&k));
    let sender = sender.ok_or("its key")?;
    f.devices.retain(|d| {
        let ok = d.parts().is_some();
        if !ok {
            crate::log(&format!("{FILE}: ignored the device {:?}", d.id));
        }
        ok
    });
    f.devices.truncate(MAX_DEVICES);
    Ok((sender, f))
}

fn position(devices: &[Device], device: &str) -> Option<usize> {
    devices
        .iter()
        .position(|d| d.id == device || d.endpoint == device)
}

/// A device for its owner to see: nothing with which one could send to it.
fn shown(d: &Device, last: Option<&Last>) -> Value {
    let who = d.parts().map(|(.., who)| who);
    json!({
        "id": d.id, "name": d.name, "service": who, "details": d.details, "lang": d.lang, "since": d.since,
        "last": last,
    })
}

/// Why an alert did not go out.
#[derive(Debug, PartialEq, Eq)]
enum Failed {
    /// Perhaps the next time.
    Now(String),
    /// Not before so many seconds.
    Later(u64, String),
    /// It does not help to try again.
    For(String),
    /// The browser does not want any more.
    Gone,
}

impl Failed {
    fn for_good(s: &str) -> Failed {
        Failed::For(s.into())
    }

    fn text(&self) -> String {
        match self {
            Failed::Now(s) | Failed::Later(_, s) | Failed::For(s) => s.clone(),
            Failed::Gone => {
                "the browser has ended its subscription: turn the alerts on again".into()
            }
        }
    }
}

fn judge(a: Answer, host: &str) -> Result<(), Failed> {
    let said = format!("{host} answered {}", a.code);
    match a.code {
        200..300 => Ok(()),
        404 | 410 => Err(Failed::Gone),
        429 | 500.. => Err(match a.retry_after {
            Some(s) => Failed::Later(s, said),
            None => Failed::Now(said),
        }),
        _ => Err(Failed::For(said)),
    }
}

/// A pane that waits for an answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Waiting {
    pane: u32,
    /// Another time is another question.
    since: u64,
    name: String,
    agent: Option<&'static str>,
    ask: String,
}

fn waiting(srv: &Server) -> Vec<Waiting> {
    let m = srv.model.lock();
    let mut all: Vec<Waiting> = m
        .panes
        .values()
        .filter(|p| p.exit_code.is_none())
        .filter(|p| matches!(p.attention.need, Some(Need::Approval | Need::Input)))
        .filter_map(|p| {
            Some(Waiting {
                pane: pane_number(&p.id)?,
                since: p.attention.since,
                name: short(p.label.as_deref().unwrap_or_default(), MAX_NAME),
                agent: p.agent.and_then(|a| match a {
                    Agent::Claude => Some("Claude"),
                    Agent::Codex => Some("Codex"),
                    Agent::Gemini => Some("Gemini"),
                    Agent::Aider => Some("Aider"),
                    Agent::Other => None,
                }),
                ask: short(p.status.reason.as_deref().unwrap_or_default(), MAX_ASK),
            })
        })
        .collect();
    drop(m);
    // Who waits longest comes first.
    all.sort_by_key(|w| (w.since, w.pane));
    all
}

/// One line without control characters, of `max` characters at most.
fn short(s: &str, max: usize) -> String {
    let words = s.split(|c: char| c.is_whitespace() || c.is_control());
    let line = words.filter(|w| !w.is_empty()).collect::<Vec<_>>();
    let line = line.join(" ");
    match line.char_indices().nth(max) {
        None => line,
        Some((i, _)) => format!("{}…", line[..i].trim_end()),
    }
}

/// What a browser gets. `sw.js` makes a sentence of it.
fn text(d: &Device, all: &[Waiting]) -> Vec<u8> {
    let mut n = all.len().min(NAMED);
    loop {
        let panes = all[..n].iter().map(|w| {
            let mut v = json!({ "id": format!("p{}", w.pane) });
            if !w.name.is_empty() {
                v["name"] = json!(w.name);
            }
            if let Some(a) = w.agent {
                v["agent"] = json!(a);
            }
            if d.details && !w.ask.is_empty() {
                v["ask"] = json!(w.ask);
            }
            v
        });
        let v = json!({
            "v": 1, "lang": d.lang, "panes": panes.collect::<Vec<_>>(), "more": all.len() - n,
        });
        let b = v.to_string().into_bytes();
        if b.len() <= crypt::MAX_TEXT || n == 0 {
            return b;
        }
        n -= 1;
    }
}

/// When to send.
struct Plan {
    times: Times,
    /// The panes that wait, with their question and since when that is known here.
    seen: HashMap<u32, (u64, Instant)>,
    /// Questions that an alert was sent for.
    told: HashMap<u32, u64>,
    sent: Option<Instant>,
}

impl Plan {
    /// A server that goes on from another: that one has told of what has waited for a while.
    fn after(times: Times, all: &[Waiting], now_s: u64) -> Plan {
        let old = all
            .iter()
            .filter(|w| w.since + times.gap.as_secs() <= now_s);
        Plan {
            times,
            seen: HashMap::new(),
            told: old.map(|w| (w.pane, w.since)).collect(),
            sent: None,
        }
    }

    /// Whether an alert goes out now, and when to look again if nothing else happens.
    fn look(
        &mut self,
        now: Instant,
        all: &[Waiting],
        typed: Option<Instant>,
    ) -> (bool, Option<Instant>) {
        let since = |w: &Waiting, seen: &HashMap<u32, (u64, Instant)>| match seen.get(&w.pane) {
            Some((s, at)) if *s == w.since => *at,
            _ => now,
        };
        self.seen = all
            .iter()
            .map(|w| (w.pane, (w.since, since(w, &self.seen))))
            .collect();
        let seen = &self.seen;
        self.told
            .retain(|p, s| seen.get(p).is_some_and(|x| x.0 == *s));
        let new = all.iter().filter(|w| !self.told.contains_key(&w.pane));
        let Some(first) = new.map(|w| seen[&w.pane].1).min() else {
            return (false, None);
        };
        let free = [
            Some(first + self.times.waited),
            typed.map(|t| t + self.times.typed),
            self.sent.map(|t| t + self.times.gap),
        ];
        let at = free.into_iter().flatten().max().unwrap_or(now);
        if at > now {
            return (false, Some(at));
        }
        self.told = all.iter().map(|w| (w.pane, w.since)).collect();
        self.sent = Some(now);
        (true, None)
    }
}

/// Sends the alerts, for as long as the server runs. Nothing wakes it while there is no device.
pub async fn run(srv: Arc<Server>) {
    let mut plan = Plan::after(srv.push.times, &waiting(&srv), now_s());
    loop {
        let mut next = None;
        if srv.push.on.load(Ordering::Relaxed) {
            let all = waiting(&srv);
            let (typed, devices) = {
                let st = srv.push.st.lock();
                (st.typed, st.devices.clone())
            };
            let (send, at) = plan.look(Instant::now(), &all, typed);
            next = at;
            if send {
                let all: Arc<[Waiting]> = all.into();
                for d in devices {
                    tokio::spawn(deliver(srv.clone(), d, all.clone()));
                }
            }
        }
        match next {
            None => srv.push.kick.notified().await,
            Some(at) => {
                let _ = tokio::time::timeout_at(at.into(), srv.push.kick.notified()).await;
            }
        }
    }
}

/// One alert to one device, with a second and a third try while one of its panes still waits.
async fn deliver(srv: Arc<Server>, d: Device, all: Arc<[Waiting]>) {
    let text = text(&d, &all);
    let mut again = AGAIN.into_iter();
    loop {
        let r = srv.push.send(&d, &text).await;
        let wait = match &r {
            Err(Failed::Now(_)) => again.next(),
            Err(Failed::Later(s, _)) => again
                .next()
                .map(|w| w.max(Duration::from_secs(*s)))
                .filter(|w| *w <= LATEST),
            _ => None,
        };
        srv.push.note(&d, &r);
        let Some(wait) = wait else { return };
        tokio::time::sleep(wait).await;
        let now = waiting(&srv);
        let still = |w: &Waiting| now.iter().any(|n| (n.pane, n.since) == (w.pane, w.since));
        if srv.push.find(&d.id).is_err() || !all.iter().any(still) {
            return;
        }
    }
}

/// The methods `push.*`. Only the owner gets here: links for guests cannot call them (share.rs).
pub async fn call(
    srv: &Arc<Server>,
    _conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: &Value,
) -> ApiResult<Value> {
    let text = |k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .ok_or_else(|| ApiErr::bad(format!("missing `{k}`")))
    };
    match method {
        "push.status" => Ok(srv.push.status(text("device").ok())),
        "push.key" => Ok(json!({ "key": srv.push.key()? })),
        "push.subscribe" => {
            let name = short(text("name").unwrap_or_default(), MAX_NAME);
            let d = Device {
                id: String::new(),
                name,
                endpoint: text("endpoint")?.into(),
                p256dh: text("p256dh")?.into(),
                auth: text("auth")?.into(),
                details: p.get("details").and_then(Value::as_bool) == Some(true),
                lang: match p.get("lang").and_then(Value::as_str) {
                    Some("ko") => Lang::Ko,
                    _ => Lang::En,
                },
                since: now_s(),
            };
            let d = srv.push.subscribe(d)?;
            srv.push.poke();
            Ok(json!({ "device": d }))
        }
        "push.unsubscribe" => {
            let device = text("device")?;
            let (d, saved) = srv.push.remove(device).ok_or_else(|| {
                ApiErr::not_found(format!("no device {} gets alerts", short(device, MAX_NAME)))
            })?;
            crate::log(&format!("alerts: off for {}", d.id));
            saved.map_err(|e| {
                ApiErr::internal(format!(
                    "{} gets no more alerts now, but that could not be saved ({}): it gets them again when the \
                     server restarts",
                    d.id, e.message
                ))
            })?;
            Ok(json!({ "device": shown(&d, None) }))
        }
        "push.test" => {
            let d = srv.push.find(text("device")?)?;
            let body = json!({ "v": 1, "lang": d.lang, "test": true }).to_string();
            let r = srv.push.send(&d, body.as_bytes()).await;
            srv.push.note(&d, &r);
            r.map_err(|e| ApiErr::internal(format!("the alert did not go out: {}", e.text())))?;
            Ok(json!({ "device": shown(&srv.push.find(&d.id)?, None) }))
        }
        _ => Err(crate::api::unknown_method(method)),
    }
}

#[cfg(test)]
mod tests;
