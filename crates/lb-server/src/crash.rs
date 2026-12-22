//! Local crash reports (format, scrubbing and pruning live in `lb_common::crash`, shared with
//! the GUI). The server's hook also logs the report path to the server log.

use std::path::Path;

pub use lb_common::crash::{DIR, KEEP, report, scrub, write_report};

/// Install the panic hook (the default one still prints to stderr afterwards).
pub fn install(home: &Path, program: &'static str) {
    lb_common::crash::install(home, program, |thread, location, written| match written {
        Ok(p) => crate::logfile::write(
            "error",
            &format!(
                "panic in thread {} at {location}; crash report {}",
                scrub(thread),
                p.display()
            ),
        ),
        Err(e) => crate::logfile::write("error", &format!("panic; crash report failed: {e}")),
    });
}
