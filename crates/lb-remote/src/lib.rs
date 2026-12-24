//! Remote access for Ladybird clients (`lb` and the GUI), done like SSH does it:
//!
//! - [`pin`]: TLS certificate pinning with trust on first use (`$LADYBIRD_HOME/known_servers.json`).
//! - [`registry`]: `$LADYBIRD_HOME/servers.json`, the servers `lb connect` registered for the GUI.
//! - [`ssh`]: the ssh command lines that start or find `ladybirdd` remotely and forward its socket.
//! - [`url`]: ws:// and wss:// endpoint parsing, and the "never send a token in clear text" rule.
//! - [`native`] (feature `ssh`): the native russh client behind `lb ssh` and SSH domains, with
//!   [`ssh_config`], [`keyfile`], [`known_hosts`] (strict) and [`release`] (local tarballs for remote installs).
//!
//! The OpenSSH path ([`ssh`]) leaves auth to ssh. The native path reads identity files and talks
//! to ssh-agent, and never logs or prints key material.

#[cfg(feature = "tokio")]
pub mod client;
#[cfg(feature = "tokio")]
pub mod forward;
#[cfg(feature = "ssh")]
pub mod keyfile;
pub mod known_hosts;
#[cfg(feature = "ssh")]
pub mod native;
pub mod pin;
pub mod registry;
pub mod release;
pub mod ssh;
pub mod ssh_config;
#[cfg(all(feature = "ssh", any(test, feature = "test-server")))]
pub mod testing;
pub mod url;

use std::io::Write;
use std::path::Path;

/// The rustls crypto provider both ends use (ring: pure Rust/asm, no C toolchain needed).
/// rustls deprecated ring's default provider only because it lacks post-quantum key exchange;
/// X25519 + TLS 1.3 with a pinned certificate is what we want here.
#[allow(deprecated)]
pub fn provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}

/// Write `data` to `path` atomically (temp file + rename), mode 0600.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let res = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Seconds since the Unix epoch.
pub fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
