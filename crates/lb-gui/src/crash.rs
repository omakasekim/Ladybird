//! Local crash reports for the GUI: `lb_common::crash`, the same format and directory as the
//! server's (`$LADYBIRD_HOME/crashes/ladybird-<unix>-<pid>-<n>.txt`, 0600), so `lb doctor` lists
//! them. Never environment variables, never terminal contents, nothing printed to the terminal
//! beyond Rust's default panic message, and nothing is ever sent anywhere.

use std::path::PathBuf;

/// Install the panic hook (the default one still prints its usual message afterwards).
pub fn install(home: PathBuf) {
    lb_common::crash::install(&home, "ladybird", |_, _, _| {});
}
