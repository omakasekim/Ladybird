//! Headless terminal conformance suite for `lb_term` (docs/conformance.md).
//!
//! The cases follow the behaviour checked by esctest (George Nachman's suite, now maintained by
//! the terminal-wg, GPL-2.0) and by vttest's screen tests. esctest's license does not fit this
//! repository, so nothing is vendored: every case here is an independent Rust test written from
//! the xterm / DEC documentation and named after the esctest case it mirrors where there is one.
//!
//! - [`vt::Vt`] drives an `lb_term::Terminal` like a PTY would: the "program" writes bytes, and
//!   everything the terminal answers (DA, DSR, DECRQM, CPR, XTVERSION, colour reports) lands in
//!   an input buffer the program reads back. Screen checks read the grid (characters and
//!   attributes), never pixels.
//! - [`pty::PtyLoop`] runs the same loop through a real kernel PTY pair (unix).
//! - [`suite`] holds the case registry, the expected status of every case (pass, policy,
//!   not supported, known failure) and the scoreboard writer.

pub mod cases;
pub mod esc;
#[cfg(unix)]
pub mod pty;
pub mod suite;
pub mod vt;

pub use suite::{Area, Case, Expect};
pub use vt::Vt;
