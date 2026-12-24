//! What one server tells the next.
//!
//! The document lies in memory without a name ([`mem`]): a head, a JSON text, and behind it the big
//! parts, which the text points to ([`Blob`]). A field that is new in a later version has a default there,
//! and a field that a version does not know is skipped. Whatever cannot be read that way needs another
//! [`FORMAT`], which older programs refuse as a whole, before anything has happened.
//!
//! Some parts can be found out again or are only nice to have, like whether a program was thinking. They
//! are JSON values that are read on their own ([`soft`](super::soft)): when one of them does not fit, only
//! that is lost.

use super::mem;
use crate::closed;
use crate::conn::{Filter, Meter, Open};
use crate::server::Model;
use lb_proto::model::{Agent, Need, StatusState};
use lb_term::Carry;
use lb_term::graphics::files::Unfinished;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;
use std::os::fd::{OwnedFd, RawFd};
use std::time::{Duration, Instant};

/// Another one is another way to write all of it.
pub const FORMAT: u32 = 1;

const MAGIC: [u8; 8] = *b"LBHANDOV";
/// The magic, the format, four bytes that are 0, and the lengths of the text and of what is behind it.
const HEAD: usize = 32;

/// Some of the bytes behind the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    at: u64,
    len: u64,
}

impl Blob {
    fn find<'a>(&self, data: &'a [u8]) -> Option<&'a [u8]> {
        let at = usize::try_from(self.at).ok()?;
        let len = usize::try_from(self.len).ok()?;
        data.get(at..at.checked_add(len)?)
    }

    /// `data`: [`Read::data`], which holds all of them.
    pub fn of<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        self.find(data).unwrap_or_default()
    }
}

/// The bytes behind the text, as they are collected, from several threads.
#[derive(Default)]
pub struct Blobs(Mutex<(u64, Vec<Vec<u8>>)>);

impl Blobs {
    pub fn add(&self, bytes: Vec<u8>) -> Blob {
        if bytes.is_empty() {
            return Blob::default();
        }
        let mut g = self.0.lock();
        let blob = Blob {
            at: g.0,
            len: bytes.len() as u64,
        };
        g.0 += blob.len;
        g.1.push(bytes);
        blob
    }
}

/// Open descriptors have the same number in both programs, because it is one process.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Fds {
    /// `ladybirdd.lock`, locked.
    pub lock: RawFd,
    pub unix: RawFd,
    pub tcp: RawFd,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Doc {
    /// The version that wrote it.
    pub version: String,
    /// The process that has it.
    pub pid: u32,
    pub fds: Fds,
    pub token: String,
    pub tls: Option<TlsPart>,
    /// When the first server came to rest.
    #[serde(with = "lb_common::mono")]
    pub since: Instant,
    /// When the first of these servers was started: in Unix seconds, and in milliseconds on the clock that
    /// nobody sets.
    pub started_at: u64,
    pub started_up_ms: u64,
    pub model: Model,
    pub panes: Vec<PanePart>,
    pub closes: closed::Closes,
    pub conns: Vec<ConnPart>,
    pub next_conn: u64,
    pub next_ui: u64,
    /// How often one server went on for another before this.
    #[serde(default)]
    pub restarts: u64,
    /// What nobody was there to be told yet.
    pub notices: Vec<(String, String)>,
    pub config: Value,
    pub shares: Value,
    pub uploads: Value,
    pub fleets: Value,
    pub history: Value,
    /// `typed::Agents`
    pub agents: Value,
    /// Events for the scripts, which come later than the panes.
    #[serde(default)]
    pub events: Vec<(String, Value)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TlsPart {
    pub certs: Vec<Blob>,
    pub key: Blob,
}

/// The program in a pane.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ProgramPart {
    /// The other side of its terminal.
    pub fd: RawFd,
    pub pid: Option<u32>,
    /// It is a child of the process that writes this. Not after a change that failed.
    pub ours: bool,
    /// Nobody has the terminal open any more, and it is read to the end.
    pub eof: bool,
    /// It has ended, and its last output may still come.
    pub exit: Option<i32>,
}

/// `pty::WaitState`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct WaitPart {
    pub exit_code: Option<i32>,
    pub state: StatusState,
    pub need: Option<Need>,
    pub ends: u64,
}

/// A pane's terminal and program. What clients see of the pane is in the model.
#[derive(Debug, Serialize, Deserialize)]
pub struct PanePart {
    pub num: u32,
    pub cols: u16,
    pub rows: u16,
    /// Lines of history at most.
    pub scrollback: usize,
    pub snapshot: Blob,
    pub carry: Carry,
    /// Half of a command to show a file, held back until the rest is there.
    #[serde(default)]
    pub files: Unfinished,
    /// Typed, but the program has not taken it yet.
    pub input: Blob,
    pub program: Option<ProgramPart>,
    pub wait: WaitPart,
    /// It has something that is not in its scrollback file yet.
    #[serde(default)]
    pub dirty: bool,
    #[serde(default, with = "sent")]
    pub sent: Option<(Instant, u64)>,
    pub cell_px: Option<(u16, u16)>,
    pub agent: Option<Agent>,
    /// The process that was found to be the agent.
    #[serde(default)]
    pub agent_pid: Option<i32>,
    #[serde(default)]
    pub clears: u64,
    #[serde(default)]
    pub questions: u64,
    #[serde(default)]
    pub tracker: Value,
    #[serde(default)]
    pub attention: Value,
}

/// `PaneRt::sent`.
mod sent {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::time::Instant;

    pub fn serialize<S: Serializer>(v: &Option<(Instant, u64)>, s: S) -> Result<S::Ok, S::Error> {
        v.map(|(t, n)| (lb_common::mono::number(t), n)).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<(Instant, u64)>, D::Error> {
        let v = Option::<(u64, u64)>::deserialize(d)?;
        Ok(v.map(|(t, n)| (lb_common::mono::moment(t), n)))
    }
}

/// A client on the Unix socket. It notices nothing.
#[derive(Debug, Serialize, Deserialize)]
pub struct ConnPart {
    pub id: u64,
    pub fd: RawFd,
    /// Read from it, but not used: half a frame, or whole ones that came too late.
    pub unread: Blob,
    /// Frames for it that are not written yet, the first one maybe in part.
    pub unsent: Blob,
    /// Answers that wait until what they say is saved.
    pub held: Vec<String>,
    /// Its requests that are still to be answered.
    pub open: Vec<(u64, Open)>,
    pub binary: bool,
    pub deflate: bool,
    pub numbered: bool,
    pub filter: Option<Filter>,
    pub attached: Vec<u32>,
    pub flow: Option<FlowPart>,
    /// Panes that it needs a snapshot of, because output for it was dropped.
    pub behind: Vec<u32>,
    /// Connections to this computer's own ports that went through it. They end here.
    pub channels: Vec<u32>,
}

/// `conn::Flow`.
#[derive(Debug, Serialize, Deserialize)]
pub struct FlowPart {
    pub window: usize,
    pub lines: Option<usize>,
    pub panes: Vec<PaneFlowPart>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PaneFlowPart {
    pub pane: u32,
    pub inflight: usize,
    pub window: usize,
    /// How fast the client is, as far as that is known.
    pub meter: Meter,
    pub patience: Duration,
    pub snapshot: usize,
    pub held: Blob,
}

impl Doc {
    fn blobs(&self) -> impl Iterator<Item = &Blob> {
        let tls = self.tls.iter().flat_map(|t| t.certs.iter().chain([&t.key]));
        let panes = self.panes.iter().flat_map(|p| [&p.snapshot, &p.input]);
        let conns = self.conns.iter().flat_map(|c| {
            let flow = c.flow.iter().flat_map(|f| &f.panes);
            [&c.unread, &c.unsent]
                .into_iter()
                .chain(flow.map(|p| &p.held))
        });
        tls.chain(panes).chain(conns)
    }

    /// Put it into memory that the next program can read.
    pub fn write(&self, blobs: Blobs) -> io::Result<OwnedFd> {
        let text = serde_json::to_vec(self).map_err(io::Error::other)?;
        let (len, parts) = blobs.0.into_inner();
        let mut head = Vec::with_capacity(HEAD);
        head.extend_from_slice(&MAGIC);
        head.extend_from_slice(&FORMAT.to_le_bytes());
        head.extend_from_slice(&0u32.to_le_bytes());
        head.extend_from_slice(&(text.len() as u64).to_le_bytes());
        head.extend_from_slice(&len.to_le_bytes());
        let mut all: Vec<&[u8]> = vec![&head, &text];
        all.extend(parts.iter().map(Vec::as_slice));
        mem::write(&all)
    }
}

/// A document, and the memory that it is in.
pub struct Read {
    pub doc: Doc,
    memory: mem::Reader,
    data: std::ops::Range<usize>,
}

impl Read {
    pub fn new(fd: RawFd) -> Result<Read, String> {
        let memory =
            mem::Reader::new(fd).map_err(|e| format!("the document cannot be read: {e}"))?;
        let (doc, data) = parse(memory.bytes())?;
        Ok(Read { doc, memory, data })
    }

    /// Where every [`Blob`] of it is.
    pub fn data(&self) -> &[u8] {
        self.memory.bytes().get(self.data.clone()).unwrap_or(&[])
    }
}

fn parse(all: &[u8]) -> Result<(Doc, std::ops::Range<usize>), String> {
    let bad = || "this is not a document of a Ladybird server".to_string();
    let head = all.get(..HEAD).ok_or_else(bad)?;
    let (magic, rest) = head.split_at(MAGIC.len());
    if magic != MAGIC {
        return Err(bad());
    }
    let u32_at = |i: usize| rest[i..i + 4].try_into().map(u32::from_le_bytes);
    let u64_at = |i: usize| rest[i..i + 8].try_into().map(u64::from_le_bytes);
    let format = u32_at(0).map_err(|_| bad())?;
    if format != FORMAT {
        return Err(format!(
            "the running server writes format {format}, and ladybirdd {} reads format {FORMAT}",
            lb_proto::VERSION
        ));
    }
    let len = |i| {
        let n = u64_at(i).map_err(|_| bad())?;
        usize::try_from(n).map_err(|_| bad())
    };
    let (text, data) = (len(8)?, len(16)?);
    let from = HEAD.checked_add(text).ok_or_else(bad)?;
    let to = from.checked_add(data).ok_or_else(bad)?;
    let body = all.get(from..to).ok_or("the document is cut off")?;
    let doc: Doc = serde_json::from_slice(&all[HEAD..from])
        .map_err(|e| format!("the document cannot be understood: {e}"))?;
    if doc.blobs().any(|b| b.find(body).is_none()) {
        return Err("the document is not complete".into());
    }
    Ok((doc, from..to))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    /// One without panes and clients.
    pub(crate) fn empty() -> Doc {
        Doc {
            version: "1.0.0".into(),
            pid: 1,
            fds: Fds {
                lock: -1,
                unix: -1,
                tcp: -1,
            },
            token: "t".into(),
            tls: None,
            since: Instant::now(),
            started_at: 5,
            started_up_ms: 6,
            model: Model::default(),
            panes: Vec::new(),
            closes: Default::default(),
            conns: Vec::new(),
            next_conn: 0,
            next_ui: 0,
            restarts: 0,
            notices: Vec::new(),
            config: Value::Null,
            shares: Value::Null,
            uploads: Value::Null,
            fleets: Value::Null,
            history: Value::Null,
            agents: Value::Null,
            events: Vec::new(),
        }
    }

    fn bytes(doc: &Doc, blobs: Blobs) -> Vec<u8> {
        let fd = doc.write(blobs).unwrap();
        mem::Reader::new(fd.as_raw_fd()).unwrap().bytes().to_vec()
    }

    #[test]
    fn what_was_written_is_read() {
        let blobs = Blobs::default();
        let mut doc = empty();
        doc.tls = Some(TlsPart {
            certs: vec![blobs.add(b"one".to_vec()), blobs.add(Vec::new())],
            key: blobs.add(b"secret".to_vec()),
        });
        let fd = doc.write(blobs).unwrap();
        let read = Read::new(fd.as_raw_fd()).unwrap();
        let tls = read.doc.tls.as_ref().unwrap();
        assert_eq!(tls.certs[0].of(read.data()), b"one");
        assert_eq!(tls.certs[1].of(read.data()), b"");
        assert_eq!(tls.key.of(read.data()), b"secret");
        assert_eq!(read.doc.started_up_ms, 6);
    }

    #[test]
    fn anything_else_is_refused() {
        let said = |all: &[u8]| parse(all).map(|_| ()).unwrap_err();
        let good = bytes(&empty(), Blobs::default());
        assert!(parse(&good).is_ok());
        assert!(said(b"").contains("not a document"));
        assert!(said(&[0; 100]).contains("not a document"));
        let mut next = good.clone();
        next[8] = 9;
        assert!(said(&next).contains("writes format 9"), "{}", said(&next));
        // Every length that is not what it says.
        for cut in 0..good.len().min(HEAD + 40) {
            assert!(parse(&good[..cut]).is_err(), "cut at {cut}");
        }
        // (A little more data than there is cannot be told: memory comes in whole pages.)
        for at in [16, 23, 26, 31] {
            let mut long = good.clone();
            long[at] = 0xff;
            assert!(parse(&long).is_err(), "byte {at}");
        }
        let blobs = Blobs::default();
        let mut doc = empty();
        doc.tls = Some(TlsPart {
            certs: Vec::new(),
            key: Blob { at: 3, len: 9 },
        });
        blobs.add(b"short".to_vec());
        assert!(said(&bytes(&doc, blobs)).contains("not complete"));
    }

    /// A later version has fields that this one does not know, and this one must not have dropped any that
    /// an earlier one relies on.
    #[test]
    fn a_field_more_does_not_hurt() {
        let mut v = serde_json::to_value(empty()).unwrap();
        v["something_new"] = serde_json::json!({ "a": [1, 2, 3] });
        assert!(serde_json::from_value::<Doc>(v).is_ok());
    }
}
