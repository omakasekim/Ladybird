//! Predictions against real shells and vi, behind the machine's own sshd and a TCP proxy that
//! holds everything back for 120 ms each way.

use std::time::{Duration, Instant};

use lb_remote::native::russh::ChannelMsg;
use lb_remote::native::{Agent, ConnectOptions, Endpoint, Route, Session};
use lb_remote::testing::openssh::{self, KeyFormat, KeyType, Options, Sshd};
use lb_term::Terminal;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::{Link, Mode, Predict};

const DELAY: Duration = Duration::from_millis(120);

/// Forward to `to`, every byte `DELAY` late in both directions. Returns the port to dial.
async fn slow_proxy(to: u16) -> u16 {
    async fn copy(mut from: impl AsyncReadExt + Unpin, mut to: impl AsyncWriteExt + Unpin) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let read = async move {
            let mut b = vec![0u8; 64 * 1024];
            while let Ok(n) = from.read(&mut b).await {
                if n == 0 || tx.send((Instant::now() + DELAY, b[..n].to_vec())).is_err() {
                    break;
                }
            }
        };
        let write = async move {
            while let Some((at, data)) = rx.recv().await {
                tokio::time::sleep_until(at.into()).await;
                if to.write_all(&data).await.is_err() {
                    break;
                }
            }
        };
        tokio::join!(read, write);
    }
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((a, _)) = l.accept().await {
            let b = TcpStream::connect(("127.0.0.1", to)).await.unwrap();
            let _ = (a.set_nodelay(true), b.set_nodelay(true));
            let ((ar, aw), (br, bw)) = (a.into_split(), b.into_split());
            tokio::spawn(copy(ar, bw));
            tokio::spawn(copy(br, aw));
        }
    });
    port
}

struct Pane {
    ch: lb_remote::native::russh::Channel<lb_remote::native::russh::client::Msg>,
    term: Terminal,
    /// The same bytes without prediction.
    plain: Terminal,
    p: Predict,
    /// What was drawn as a prediction, frame by frame.
    drawn: Vec<String>,
}

impl Pane {
    fn frame(&mut self) {
        self.p.update(&self.term, Instant::now());
        if let Some(s) = self.p.shown(&self.term) {
            let mut c = s.cells;
            c.sort();
            self.drawn.push(c.iter().filter_map(|x| x.2).collect());
        }
    }

    /// Let output in for `ms`, with a frame for each piece and every 16 ms.
    async fn pass(&mut self, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            match tokio::time::timeout(Duration::from_millis(16), self.ch.wait()).await {
                Ok(Some(ChannelMsg::Data { data })) => {
                    self.term.feed(&data);
                    self.plain.feed(&data);
                }
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => panic!("the shell ended"),
            }
            self.frame();
        }
    }

    /// Let output in until the terminal is as `is` says.
    async fn until(&mut self, what: &str, is: impl Fn(&Terminal) -> bool) {
        let t = Instant::now();
        while !is(&self.term) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "not {what}:\n{}",
                self.term.text(false, None)
            );
            self.pass(20).await;
        }
    }

    async fn wait_for(&mut self, text: &str) {
        let shows = |t: &Terminal| t.text(false, None).contains(text);
        self.until(&format!("{text:?} on the screen"), shows).await;
    }

    async fn key(&mut self, k: &[u8], gap: u64) {
        self.p.input(&self.term, k, Instant::now());
        self.ch.data(k).await.unwrap();
        self.frame();
        self.pass(gap).await;
    }

    async fn text(&mut self, s: &str) {
        for c in s.chars() {
            self.key(c.to_string().as_bytes(), 60).await;
        }
    }

    fn longest(&self) -> usize {
        let n = self.drawn.iter().map(|d| d.chars().count()).max();
        n.unwrap_or(0)
    }
}

/// One shell through its paces.
async fn drive(session: &Session, shell: &str) {
    if shell.starts_with("zsh") && !std::path::Path::new("/bin/zsh").exists() {
        println!("SKIPPED zsh: not installed");
        return;
    }
    let ch = session.open_pty("xterm-256color", 80, 12).await.unwrap();
    let mut p = Pane {
        ch,
        term: Terminal::new(80, 12, 100),
        plain: Terminal::new(80, 12, 100),
        p: Predict::default(),
        drawn: Vec::new(),
    };
    p.p.configure(Mode::Auto, Link::Remote(Some(240.0)));
    let start = format!("exec env PS1='re''ady> ' HISTFILE= {shell}\r");
    p.ch.data(start.as_bytes()).await.unwrap();
    p.wait_for("\nready>").await;
    p.pass(300).await;

    // Typing runs ahead of the echo, also over a correction and Korean text.
    p.text("echo hello wurld").await;
    assert!(p.longest() >= 3, "{shell}: {:?}", p.drawn);
    for _ in 0..4 {
        p.key(b"\x7f", 60).await;
    }
    p.text("orld ").await;
    p.key("한국어".as_bytes(), 60).await;
    assert!(
        p.drawn.iter().any(|d| d.ends_with("한국어")),
        "{shell}: {:?}",
        p.drawn
    );
    p.key(b"\r", 0).await;
    p.wait_for("\nhello world 한국어").await;
    p.pass(400).await;

    // No echo: nothing of it is ever drawn.
    p.text("echo se\"\"cret; read -s x; echo got=$x").await;
    p.key(b"\r", 0).await;
    p.wait_for("\nsecret").await;
    p.pass(300).await;
    p.drawn.clear();
    p.text("S3cret").await;
    p.key(b"\r", 0).await;
    p.wait_for("\ngot=S3cret").await;
    assert!(p.drawn.is_empty(), "{shell}: {:?}", p.drawn);

    // vi: commands do not show, inserted text does once it proved itself.
    if std::path::Path::new("/usr/bin/vi").exists() {
        p.pass(300).await;
        p.text("vi -u NONE -n").await;
        p.key(b"\r", 0).await;
        // Its empty lines are the last thing that it draws.
        p.until("in vi", |t| {
            t.modes().alt_screen && t.text(false, None).contains("\n~")
        })
        .await;
        p.pass(500).await;
        p.drawn.clear();
        p.text("jjkkhl").await;
        assert!(p.drawn.is_empty(), "{:?}", p.drawn);
        p.key(b"i", 500).await;
        p.text("the").await;
        p.wait_for("the").await;
        p.text(" quick brown fox jumps").await;
        assert!(p.longest() >= 3, "{:?}", p.drawn);
        p.key(b"\x1b", 700).await;
        p.wait_for("the quick brown fox jumps").await;
        p.drawn.clear();
        p.text("0wwx").await;
        p.text(":q!").await;
        p.key(b"\r", 0).await;
        p.until("out of vi", |t| !t.modes().alt_screen).await;
    }

    // Quiet again: no guess is left, and the terminal is what it is without them.
    p.pass(3300).await;
    assert_eq!(p.p.shown(&p.term), None);
    assert_eq!(p.p.deadline(), None);
    assert_eq!(p.term.snapshot(), p.plain.snapshot());
}

#[test]
fn real_shells_and_vi_over_a_slow_link() {
    let Some(bin) = openssh::find("real_shells_and_vi_over_a_slow_link") else {
        return;
    };
    let dir = tempfile::Builder::new()
        .prefix("lbo")
        .tempdir_in(lb_common::testdir::short_root())
        .unwrap();
    let key = dir.path().join("id");
    openssh::keygen(&key, KeyType::Ed25519, KeyFormat::OpenSsh, "").unwrap();
    let sdir = dir.path().join("s");
    std::fs::create_dir(&sdir).unwrap();
    let srv = Sshd::start(
        &bin,
        &sdir,
        &Options {
            host_keys: vec![KeyType::Ed25519],
            authorized: std::fs::read_to_string(dir.path().join("id.pub")).unwrap(),
            config: Vec::new(),
        },
    )
    .unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let port = slow_proxy(srv.port()).await;
        let known = srv.known_hosts("127.0.0.1", KeyType::Ed25519).unwrap();
        let known_hosts = dir.path().join("known_hosts");
        std::fs::write(
            &known_hosts,
            known.replace(&format!(":{}", srv.port()), &format!(":{port}")),
        )
        .unwrap();
        let route = Route::direct(Endpoint {
            alias: "slow".into(),
            host: "127.0.0.1".into(),
            port,
            user: openssh::user().unwrap(),
            identity_files: vec![key.clone()],
            identities_only: false,
            known_hosts: vec![known_hosts],
            ..Default::default()
        });
        let opts = ConnectOptions {
            agent: Agent::Off,
            ..Default::default()
        };
        let session = match Session::connect(&route, &opts).await {
            Ok(s) => s,
            Err(e) => panic!("{e:#}\nsshd says:\n{}", srv.log()),
        };
        tokio::join!(
            drive(&session, "bash --norc --noprofile -i"),
            drive(&session, "zsh -f -i")
        );
    });
    drop(srv);
}
