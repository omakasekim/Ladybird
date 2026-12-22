//! All cases, one module per area. Each module exposes `cases() -> Vec<Case>`.
//!
//! Naming: `<esctest class>_<esctest case>` in snake case where the case mirrors an esctest
//! test; other names describe the check.

use crate::suite::Case;

pub mod bidi;
pub mod charsets;
pub mod colors;
pub mod cursor;
pub mod decrqm;
pub mod erase;
pub mod input;
pub mod kitty;
pub mod margins;
pub mod modes;
#[cfg(unix)]
pub mod pty;
pub mod reports;
pub mod reset;
pub mod rqss;
pub mod sgr;
pub mod sync;
pub mod tabs;
pub mod vttest;
pub mod width;
pub mod winops;

pub fn all() -> Vec<Case> {
    let mut v = Vec::new();
    v.extend(cursor::cases());
    v.extend(margins::cases());
    v.extend(erase::cases());
    v.extend(tabs::cases());
    v.extend(charsets::cases());
    v.extend(sgr::cases());
    v.extend(modes::cases());
    v.extend(decrqm::cases());
    v.extend(reports::cases());
    v.extend(rqss::cases());
    v.extend(colors::cases());
    v.extend(winops::cases());
    v.extend(input::cases());
    v.extend(kitty::cases());
    v.extend(sync::cases());
    v.extend(width::cases());
    v.extend(bidi::cases());
    v.extend(reset::cases());
    v.extend(vttest::cases());
    #[cfg(unix)]
    v.extend(pty::cases());
    v
}
