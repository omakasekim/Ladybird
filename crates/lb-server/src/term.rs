//! The emulator and status heuristics come from `lb_term`.

pub use lb_term::status::{StatusTracker, default_resume, detect_agent};
pub use lb_term::{Block, TermEvent, Terminal};
