//! The whole window without a window (tests only): the real [`App`] with its key engine, mouse and
//! input-method routing, network layer and renderer, against a real `ladybirdd` in a temporary
//! home. Input goes in where winit's events do, frames come out of an offscreen texture.
//!
//! What this leaves out is what only a window has: AppKit's events themselves, presenting, the menu
//! bar, the system clipboard (a string stands in for it) and opening files.
//!
//! `LB_DRIVE_OUT=dir` writes the frames the tests ask for ([`Drive::shot`]) as PNGs.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lb_common::testdir::TestDir;
use lb_remote::registry::{Registry, ServerEntry, Transport};
use lb_remote::testing::link::{SlowLink, Speed};
use lb_term::input::KeyAction;
use serde_json::{Value, json};
use winit::event::{DeviceId, ElementState, Ime, MouseButton, MouseScrollDelta, TouchPhase};
use winit::keyboard::{Key, KeyLocation, ModifiersState, NamedKey, NativeKeyCode, PhysicalKey};

use super::*;
use crate::input::layout::us_shift;
use crate::term::keys;

/// Long enough for a loaded machine; a condition that holds ends the wait at once.
const PATIENCE: Duration = Duration::from_secs(20);

/// The server process: this test binary again, in [`serve`].
struct Daemon {
    child: Child,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Not a test: the server that [`Drive`] starts.
#[test]
#[ignore = "the server process of the window tests"]
fn serve() {
    let Some(home) = std::env::var_os("LB_DRIVE_SERVE") else {
        return;
    };
    lb_server::run_blocking(lb_server::server::Options {
        home: home.into(),
        port: Some(0),
        ..Default::default()
    })
    .unwrap();
}

pub(crate) struct Drive {
    pub app: App,
    events: mpsc::Receiver<UserEvent>,
    /// The way to the server, when that is on another computer ([`Drive::far`]).
    pub link: Option<SlowLink>,
    // Before the folder: the server ends first.
    server: Option<Daemon>,
    dir: TestDir,
    mods: ModifiersState,
}

/// What the window calls the server of [`Drive::far`].
pub(crate) const FAR: &str = "x-far";

fn renderer(size: (u32, u32)) -> Option<Renderer> {
    match Renderer::new_offscreen(size.0, size.1, Fonts::new("Menlo", 13.0, None)) {
        Ok(r) => Some(r),
        Err(e) => {
            println!("SKIP: no GPU adapter for offscreen rendering ({e})");
            None
        }
    }
}

/// A fresh folder with init.lua and what a shell reads.
fn home(dir: &Path, lua: &str) {
    let user = dir.join("user");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join(".zshrc"), "PS1='$ '\nunsetopt PROMPT_SP\n").unwrap();
    std::fs::write(dir.join("init.lua"), lua).unwrap();
}

impl Drive {
    /// A window of `size` (logical px) on a fresh home whose init.lua is `lua`, once its first shell
    /// shows a prompt. None without a GPU adapter.
    pub fn new(name: &str, size: (u32, u32), lua: &str) -> Option<Drive> {
        let r = renderer(size)?;
        let dir = TestDir::short(name);
        home(&dir, lua);
        let server = Some(start(&dir));
        let mut d = Drive::open(r, dir, server, None);
        d.until("the first prompt", |a| {
            a.focused_key()
                .and_then(|k| a.panes.get(&k))
                .is_some_and(|v| v.term.lock().text(false, None).contains('$'))
        });
        Some(d)
    }

    /// A window whose one server is on another computer, at the end of a way like `speed`. `scene`
    /// talks to the server directly, before there is a window. Returns with the window just opened:
    /// nothing has come over the link yet.
    pub fn far(
        name: &str,
        size: (u32, u32),
        lua: &str,
        speed: Speed,
        scene: impl FnOnce(&mut Direct),
    ) -> Option<Drive> {
        Drive::far_by(name, size, lua, speed, scene, None)
    }

    /// The same with something else `between` the link and the server: the socket of what passes on
    /// to it.
    pub fn far_by(
        name: &str,
        size: (u32, u32),
        lua: &str,
        speed: Speed,
        scene: impl FnOnce(&mut Direct),
        between: Option<&Path>,
    ) -> Option<Drive> {
        let r = renderer(size)?;
        let dir = TestDir::short(name);
        home(&dir, lua);
        let there = dir.join("far");
        home(&there, "");
        let server = Some(start(&there));
        scene(&mut Direct::to(&there));
        let socket = dir.join("link.sock");
        let its = there.join("ladybird.sock");
        let link = SlowLink::start(&socket, between.unwrap_or(&its), speed).unwrap();
        let mut known = Registry::default();
        known
            .upsert(ServerEntry {
                name: "far".into(),
                transport: Transport::Ssh {
                    socket: socket.to_string_lossy().into_owned(),
                    ssh: lb_remote::ssh::SshSpec::new("far", None, Path::new("")),
                },
                added_at: 0,
                clipboard_sync: Default::default(),
            })
            .unwrap();
        known.save(&dir).unwrap();
        Some(Drive::open(r, dir, server, Some(link)))
    }

    fn open(r: Renderer, dir: TestDir, server: Option<Daemon>, link: Option<SlowLink>) -> Drive {
        let (tx, events) = mpsc::channel();
        let wake = tx.clone();
        let net = Net::start(Arc::new(move || {
            let _ = wake.send(UserEvent::Wake);
        }));
        let home = dir.to_path_buf();
        let mut app = App::new(Proxy::Queue(tx), Instant::now(), net, home);
        app.chrome.empty.welcome = false;
        app.r = Some(r);
        app.connect_servers();
        Drive {
            app,
            events,
            link,
            server,
            dir,
            mods: ModifiersState::empty(),
        }
    }

    pub fn stop_server(&mut self) {
        self.server = None;
    }

    pub fn start_server(&mut self) {
        self.server = Some(start(&self.dir));
    }

    /// A connection of our own to the server of [`far`](Self::far), past the link.
    pub fn direct(&self) -> Direct {
        Direct::to(&self.dir.join("far"))
    }

    /// One turn of the event loop: what is queued, then a frame when one is due.
    pub fn turn(&mut self) {
        self.app.pumped = false;
        while let Ok(ev) = self.events.try_recv() {
            self.app.on_user_event(ev);
        }
        if !self.app.backlog.is_empty() || self.app.pump_again {
            self.app.pumped = false;
            self.app.pump();
        }
        self.app.collect_parsed();
        let now = Instant::now();
        self.app.flush_resizes(now);
        self.app.pump_paste();
        self.app.search_tick();
        if self.app.redraw_at.is_some_and(|t| t <= now) {
            self.app.redraw_at = None;
            self.app.needs_redraw = true;
        }
        if self.app.needs_redraw {
            self.app.frame();
        }
    }

    /// Sleeps as the event loop does, until something wakes it or `most` is over; true if a frame was
    /// drawn then.
    pub fn sleep(&mut self, most: Duration) -> bool {
        let now = Instant::now();
        // A frame asked for from outside the loop wakes it.
        let asked = self.app.needs_redraw && self.app.redraw_at.is_none();
        let next = if asked {
            Some(now)
        } else {
            self.app.next_deadline(now)
        };
        let wait = next.map_or(most, |t| t.saturating_duration_since(now).min(most));
        if let Ok(ev) = self.events.recv_timeout(wait) {
            self.app.on_user_event(ev);
            while let Ok(ev) = self.events.try_recv() {
                self.app.on_user_event(ev);
            }
        }
        if !self.app.backlog.is_empty() || self.app.pump_again {
            self.app.pump();
        }
        self.app.on_timers();
        self.app.pumped = false;
        self.app.collect_parsed();
        let now = Instant::now();
        self.app.flush_resizes(now);
        self.app.pump_paste();
        self.app.search_tick();
        let before = self.app.last_frame;
        if self.app.needs_redraw {
            self.app.draw_when_due(now);
        }
        self.app.last_frame != before
    }

    /// Turns until `ok`, or fails saying `what` did not come.
    #[track_caller]
    pub fn until(&mut self, what: &str, ok: impl Fn(&App) -> bool) {
        let t = Instant::now();
        loop {
            self.turn();
            if ok(&self.app) && !self.app.needs_redraw {
                return;
            }
            if t.elapsed() > PATIENCE {
                self.shot("timeout");
                let came = if ok(&self.app) {
                    " (it came, but the window draws on and on)"
                } else {
                    ""
                };
                panic!(
                    "waited for {what}{came}; {} requests without an answer, {:?}; on screen:\n{}",
                    self.app.calls.len(),
                    self.app.state.focus,
                    self.screen()
                );
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    /// Lets things settle: turns for `ms`.
    pub fn rest(&mut self, ms: u64) {
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(ms) {
            self.turn();
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn set_mods(&mut self, m: ModifiersState) {
        if self.mods != m {
            self.mods = m;
            self.app
                .on_window_event(WindowEvent::ModifiersChanged(m.into()));
        }
    }

    /// Presses and releases a chord as written in a keymap ("cmd+shift+d", "enter", "a"). The tests
    /// name the Mac's keys; on another system it is the key that does the same there.
    pub fn key(&mut self, chord: &str) {
        let chord = key_on(lb_config::Platform::current(), chord);
        let (m, rest) = parts(&chord);
        let named = match rest {
            "enter" => Some(NamedKey::Enter),
            "escape" => Some(NamedKey::Escape),
            "tab" => Some(NamedKey::Tab),
            "space" => Some(NamedKey::Space),
            "backspace" => Some(NamedKey::Backspace),
            "up" => Some(NamedKey::ArrowUp),
            "down" => Some(NamedKey::ArrowDown),
            "left" => Some(NamedKey::ArrowLeft),
            "right" => Some(NamedKey::ArrowRight),
            "pageup" => Some(NamedKey::PageUp),
            "pagedown" => Some(NamedKey::PageDown),
            _ => None,
        };
        let (base, logical, text) = match named {
            Some(n) => {
                let text = match n {
                    NamedKey::Space => Some(" ".to_owned()),
                    NamedKey::Enter => Some("\r".to_owned()),
                    _ => None,
                };
                (Key::Named(n), Key::Named(n), text)
            }
            None => {
                let c = rest.chars().next().expect("a key");
                let l = if m.shift_key() { us_shift(c) } else { c };
                let key = |c: char| Key::Character(c.to_string().into());
                (key(c), key(l), Some(l.to_string()))
            }
        };
        self.set_mods(m);
        for action in [KeyAction::Press, KeyAction::Release] {
            let t = (action == KeyAction::Press).then_some(text.as_deref());
            let t = t.flatten();
            let physical = PhysicalKey::Unidentified(NativeKeyCode::Unidentified);
            self.app.key_event(keys::Raw {
                action,
                logical: &logical,
                physical,
                location: KeyLocation::Standard,
                base: &base,
                text: t,
                all: t,
                mods: m,
            });
            // Drawn while the modifiers are still down, as a hand does it.
            self.turn();
        }
        self.set_mods(ModifiersState::empty());
        self.turn();
    }

    /// Types ASCII, one key after the other.
    pub fn typed(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' => self.key("enter"),
                ' ' => self.key("space"),
                c => {
                    let l = c.to_ascii_lowercase();
                    if l != c {
                        self.key(&format!("shift+{l}"));
                    } else {
                        self.key(&c.to_string());
                    }
                }
            }
        }
    }

    /// Hangul as the input method sends it: every syllable is composed, then committed.
    pub fn hangul(&mut self, text: &str) {
        for c in text.chars() {
            self.compose(&c.to_string());
            self.app
                .on_window_event(WindowEvent::Ime(Ime::Preedit(String::new(), None)));
            self.app
                .on_window_event(WindowEvent::Ime(Ime::Commit(c.to_string())));
            self.turn();
        }
    }

    /// A syllable that is still being composed.
    pub fn compose(&mut self, text: &str) {
        self.app
            .on_window_event(WindowEvent::Ime(Ime::Preedit(text.into(), None)));
        self.turn();
    }

    pub fn mouse(&mut self, x: f32, y: f32) {
        self.app.on_window_event(WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(x as f64, y as f64),
        });
        self.turn();
    }

    fn button(&mut self, state: ElementState) {
        self.app.on_window_event(WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state,
            button: MouseButton::Left,
        });
        self.turn();
    }

    pub fn click(&mut self, x: f32, y: f32) {
        self.mouse(x, y);
        self.button(ElementState::Pressed);
        self.button(ElementState::Released);
    }

    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.mouse(from.0, from.1);
        self.button(ElementState::Pressed);
        for i in 1..=4 {
            let f = i as f32 / 4.0;
            self.mouse(from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
        }
        self.button(ElementState::Released);
    }

    /// Wheel notches, up is positive.
    pub fn wheel(&mut self, notches: f32) {
        self.app.on_window_event(WindowEvent::MouseWheel {
            device_id: DeviceId::dummy(),
            delta: MouseScrollDelta::LineDelta(0.0, notches),
            phase: TouchPhase::Moved,
        });
        self.turn();
    }

    /// A request to the server, not through the window (to set the scene).
    pub fn call(&mut self, method: &str, params: Value) {
        self.app.call(LOCAL, method, params);
        self.turn();
    }

    /// Runs `sh -c script` in a new split of the focused pane; its pane id.
    pub fn split_running(&mut self, script: &str, extra: Value) -> String {
        let before: Vec<String> = self.local().panes.keys().cloned().collect();
        let mut p = json!({ "direction": "right", "command": ["/bin/sh", "-c", script] });
        for (k, v) in extra.as_object().into_iter().flatten() {
            p[k.as_str()] = v.clone();
        }
        p["target"] = json!(self.app.state.focus.as_ref().map(|f| f.pane.clone()));
        self.call("pane.split", p);
        let n = before.len();
        self.until("the split", |a| a.state.servers[LOCAL].panes.len() > n);
        let mut ids = self.local().panes.keys();
        ids.find(|k| !before.contains(k)).unwrap().clone()
    }

    pub fn local(&self) -> &ServerView {
        &self.app.state.servers[LOCAL]
    }

    pub fn focus(&self) -> Focus {
        self.app.state.focus.clone().expect("a focused pane")
    }

    /// Visible text of the focused pane.
    pub fn screen(&self) -> String {
        let v = self.app.focused_key().and_then(|k| self.app.panes.get(&k));
        v.map(|v| {
            let t = v.term.lock();
            let top = t.viewport_to_abs(0);
            t.text_abs(top, top + i64::from(t.rows()) - 1)
        })
        .unwrap_or_default()
    }

    /// Types a command into the focused pane and waits for `shows` in its output.
    #[track_caller]
    pub fn run(&mut self, cmd: &str, shows: &str) {
        self.typed(cmd);
        self.typed("\n");
        self.until(shows, |a| pane_text(a).contains(shows));
    }

    /// Writes the present frame to `$LB_DRIVE_OUT/<name>.png`.
    pub fn shot(&mut self, name: &str) {
        let Some(dir) = std::env::var_os("LB_DRIVE_OUT") else {
            return;
        };
        self.app.redraw();
        self.app.frame();
        let r = self.app.r.as_ref().expect("a renderer");
        let (w, h) = r.size();
        let rgba = r.read_pixels().unwrap();
        let rgb = rgba.as_chunks::<4>().0.iter();
        let img = crate::goldens::Image {
            w,
            h,
            rgb: rgb.flat_map(|p| [p[0], p[1], p[2]]).collect(),
        };
        img.save(&PathBuf::from(dir).join(format!("{name}.png")))
            .unwrap();
    }
}

/// All text of the focused pane, with its scrollback.
pub(crate) fn pane_text(a: &App) -> String {
    let v = a.focused_key().and_then(|k| a.panes.get(&k));
    v.map(|v| v.term.lock().text(true, None))
        .unwrap_or_default()
}

/// The modifiers of a chord, and its key.
fn parts(chord: &str) -> (ModifiersState, &str) {
    let mut m = ModifiersState::empty();
    let mut rest = chord;
    for (name, bit) in [
        ("cmd+", ModifiersState::SUPER),
        ("ctrl+", ModifiersState::CONTROL),
        ("alt+", ModifiersState::ALT),
        ("shift+", ModifiersState::SHIFT),
    ] {
        if let Some(r) = rest.strip_prefix(name) {
            m |= bit;
            rest = r;
        }
    }
    (m, rest)
}

/// What a key of the Mac is on `system`: the default key of the same action. One that belongs to no
/// action stays what it is.
fn key_on(system: lb_config::Platform, chord: &str) -> String {
    use lb_config::{Platform, default_keymap};
    if system == Platform::Mac {
        return chord.to_owned();
    }
    let mac = default_keymap(Platform::Mac);
    let Some(mac) = mac.iter().find(|b| b.keys == chord) else {
        return chord.to_owned();
    };
    let there = default_keymap(system);
    let same = there
        .iter()
        .find(|b| (&b.action, &b.args) == (&mac.action, &mac.args));
    let same = same.unwrap_or_else(|| panic!("{chord}: {} has no key there", mac.action));
    same.keys.clone()
}

/// A plain connection to a server, one call at a time.
pub(crate) struct Direct {
    s: std::os::unix::net::UnixStream,
    buf: Vec<u8>,
    id: u64,
}

impl Direct {
    fn to(home: &Path) -> Direct {
        let s = std::os::unix::net::UnixStream::connect(home.join("ladybird.sock")).unwrap();
        s.set_read_timeout(Some(PATIENCE)).unwrap();
        Direct {
            s,
            buf: Vec::new(),
            id: 0,
        }
    }

    #[track_caller]
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        use std::io::{Read as _, Write as _};
        self.id += 1;
        let text = json!({ "id": self.id, "method": method, "params": params }).to_string();
        let mut out = Vec::new();
        lb_proto::frame::encode_frame(lb_proto::frame::FRAME_JSON, text.as_bytes(), &mut out);
        self.s.write_all(&out).unwrap();
        loop {
            while let Some((_, body, used)) = lb_proto::frame::decode_frame(&self.buf).unwrap() {
                let v: Value = serde_json::from_slice(body).unwrap();
                self.buf.drain(..used);
                if v["id"] == self.id {
                    assert!(v["error"].is_null(), "{method}: {}", v["error"]);
                    return v["result"].clone();
                }
            }
            let mut some = [0u8; 65536];
            let n = match self.s.read(&mut some) {
                // A signal came in between: the system does not go on by itself with a socket that has a time limit.
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                read => read.unwrap(),
            };
            assert_ne!(n, 0, "the server closed the connection");
            self.buf.extend_from_slice(&some[..n]);
        }
    }

    /// The last lines of a pane, once they have `what` in them.
    #[track_caller]
    pub fn shows(&mut self, pane: &str, what: &str) {
        let t = Instant::now();
        loop {
            let v = self.call("pane.capture", json!({ "target": pane, "lines": 5 }));
            let text = v["text"].as_str().unwrap_or_default().to_owned();
            if text.contains(what) {
                return;
            }
            assert!(
                t.elapsed() < PATIENCE,
                "waited for {what:?}, there is:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn start(home: &Path) -> Daemon {
    let _ = std::fs::remove_file(home.join("server.json"));
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::drive::serve", "--ignored", "--nocapture"])
        .env("LB_DRIVE_SERVE", home)
        .env("LADYBIRD_HOME", home)
        .env("HOME", home.join("user"))
        .env("SHELL", "/bin/zsh")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .env_remove("LADYBIRD_PANE")
        .env_remove("LADYBIRD_SERVER")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let d = Daemon { child };
    let t = Instant::now();
    while !home.join("server.json").exists() || !home.join("ladybird.sock").exists() {
        assert!(t.elapsed() < PATIENCE, "the server did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    d
}

#[path = "drive_hands.rs"]
mod hands;
#[cfg(target_os = "macos")]
#[path = "drive_mac.rs"]
mod mac;
#[path = "drive_tests.rs"]
mod tests;
#[path = "typing_tests.rs"]
mod typing_tests;
#[path = "drive_x11.rs"]
mod x11;

#[path = "far_tests.rs"]
mod far_tests;
