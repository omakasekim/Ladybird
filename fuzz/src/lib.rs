//! Fuzz targets for Ladybird's untrusted-input surfaces (docs/SECURITY.md).
//!
//! Every target is `fn(&[u8])` and must never panic, hang or allocate without bound on any input.
//! Targets that have an oracle assert it (a panic is a finding):
//! - `term_feed`: lb_term (forked vte parser + fast path + OSC pre-scan) against stock alacritty;
//! - `snapshot`: `snapshot()` replayed into a fresh terminal gives exactly the same terminal;
//! - `cold`: a terminal that compresses its scrollback equals one that does not, for every
//!   reader and after every operation (0.7.0);
//! - `proto_frame`: decode/encode round trip;
//! - `upload_name`: sanitised names never escape `uploads/`;
//! - `links`: ranges are in bounds, on char boundaries, sorted and disjoint;
//! - `bidi_rows`: display-order maps are inverse permutations within the row (0.6.0);
//! - `runbook`: Markdown runbooks parse deterministically with unique, numbered steps (0.6.0).
//!
//! Driven by `lbfuzz` (stable toolchain, `src/bin/lbfuzz.rs`) and replayed from `fuzz/corpus/`
//! by `tests/corpus.rs` on every `cargo test`.

pub mod redteam;
pub mod scrollback;
pub mod targets;
pub mod v6;

/// A fuzz target: must not panic on any input.
pub type Target = fn(&[u8]);

/// (name, target) for every fuzz target.
pub const TARGETS: &[(&str, Target)] = &[
    ("proto_frame", targets::proto_frame),
    ("proto_json", targets::proto_json),
    ("term_feed", targets::term_feed),
    ("snapshot", targets::snapshot),
    ("cold", scrollback::cold),
    ("graphics", targets::graphics),
    ("kitty_keys", targets::kitty_keys),
    ("links", targets::links),
    ("lua_config", targets::lua_config),
    ("upload_name", targets::upload_name),
    ("http_head", targets::http_head),
    ("journal", redteam::journal),
    ("feed_split", redteam::feed_split),
    ("cast_feed", redteam::cast_feed),
    ("attach_filter", redteam::attach_filter),
    ("history_secrets", redteam::history_secrets),
    ("bidi_rows", v6::bidi_rows),
    ("runbook", v6::runbook),
    ("ssh_config", v6::ssh_config),
    ("key_file", v6::key_file),
];

pub fn target(name: &str) -> Option<fn(&[u8])> {
    TARGETS.iter().find(|(n, _)| *n == name).map(|(_, f)| *f)
}

/// Small byte reader that turns fuzz input into structured choices (never panics, yields zeros
/// once exhausted).
pub struct Bytes<'a> {
    data: &'a [u8],
}

impl<'a> Bytes<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Bytes { data }
    }
    pub fn u8(&mut self) -> u8 {
        match self.data.split_first() {
            Some((b, rest)) => {
                self.data = rest;
                *b
            }
            None => 0,
        }
    }
    pub fn u16(&mut self) -> u16 {
        u16::from(self.u8()) | (u16::from(self.u8()) << 8)
    }
    pub fn u32(&mut self) -> u32 {
        u32::from(self.u16()) | (u32::from(self.u16()) << 16)
    }
    pub fn bool(&mut self) -> bool {
        self.u8() & 1 == 1
    }
    pub fn take(&mut self, n: usize) -> &'a [u8] {
        let n = n.min(self.data.len());
        let (a, b) = self.data.split_at(n);
        self.data = b;
        a
    }
    pub fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.data)
    }
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}
