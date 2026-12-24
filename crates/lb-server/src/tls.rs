//! TLS for the TCP port (wss://): a self-signed certificate made once with rcgen and kept in
//! `$LADYBIRD_HOME/tls/` (dir 0700, files 0600). Clients pin its SHA-256 fingerprint (trust on
//! first use, see lb_remote::pin), so no CA is involved and the key never leaves this machine.

#[cfg(unix)]
use crate::handover::doc::{Blobs, TlsPart};
use anyhow::{Context, Result};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::path::Path;
use std::sync::Arc;

pub struct Tls {
    pub acceptor: tokio_rustls::TlsAcceptor,
    /// "sha256:<hex>" of the certificate DER.
    pub fingerprint: String,
    /// What it was made of, for another server that goes on from here.
    #[cfg_attr(not(unix), expect(dead_code, reason = "nothing goes over there"))]
    made_of: (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>),
}

#[cfg(unix)]
impl Tls {
    pub(crate) fn hand_over(&self, blobs: &Blobs) -> TlsPart {
        let (certs, key) = &self.made_of;
        TlsPart {
            certs: certs.iter().map(|c| blobs.add(c.to_vec())).collect(),
            key: blobs.add(key.secret_der().to_vec()),
        }
    }

    /// The same certificate, without a look at the disk.
    pub(crate) fn take_over(part: &TlsPart, data: &[u8]) -> Result<Tls> {
        let certs = part.certs.iter();
        let certs = certs.map(|c| CertificateDer::from(c.of(data).to_vec()));
        let key = PrivateKeyDer::try_from(part.key.of(data).to_vec());
        let key = key.map_err(anyhow::Error::msg).context("the TLS key")?;
        serve(certs.collect(), key)
    }
}

const CERT: &str = "cert.pem";
const KEY: &str = "key.pem";

/// Names the certificate is issued for. Clients pin the fingerprint, so this is informational.
fn alt_names(listen: &str) -> Vec<String> {
    let mut v = vec!["localhost".to_string(), "127.0.0.1".into(), "::1".into()];
    let host = crate::procinfo::hostname();
    if !host.is_empty() && !v.contains(&host) {
        v.push(host);
    }
    let l = listen.trim_start_matches('[').trim_end_matches(']');
    let unspecified = l
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_unspecified());
    if !l.is_empty() && !unspecified && !v.iter().any(|x| x == l) {
        v.push(l.to_string());
    }
    v
}

fn write_0600(path: &Path, data: &[u8]) -> Result<()> {
    crate::server::write_atomic(path, data, 0o600)
        .with_context(|| format!("writing {}", path.display()))
}

fn generate(dir: &Path, listen: &str) -> Result<()> {
    let ck = rcgen::generate_simple_self_signed(alt_names(listen))
        .context("generating the TLS certificate")?;
    // Key first: a cert without its key is regenerated on the next start anyway.
    write_0600(&dir.join(KEY), ck.signing_key.serialize_pem().as_bytes())?;
    write_0600(&dir.join(CERT), ck.cert.pem().as_bytes())?;
    crate::log(&format!("generated a TLS certificate in {}", dir.display()));
    Ok(())
}

/// Windows: files inherit the profile directory's ACL; nothing to tighten.
#[cfg(not(unix))]
fn tighten(_path: &Path) {}

#[cfg(unix)]
fn tighten(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = std::fs::metadata(path)
        && m.permissions().mode() & 0o077 != 0
    {
        crate::log(&format!(
            "{}: was readable by others; now 0600",
            path.display()
        ));
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

fn load(dir: &Path) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let certs = CertificateDer::pem_file_iter(dir.join(CERT))
        .context("reading tls/cert.pem")?
        .collect::<Result<Vec<_>, _>>()
        .context("parsing tls/cert.pem")?;
    if certs.is_empty() {
        anyhow::bail!("tls/cert.pem has no certificate");
    }
    let key = PrivateKeyDer::from_pem_file(dir.join(KEY)).context("reading tls/key.pem")?;
    Ok((certs, key))
}

/// Load `home/tls/{cert,key}.pem`, creating them on first use (or when unreadable).
pub fn load_or_create(home: &Path, listen: &str) -> Result<Tls> {
    let dir = home.join("tls");
    crate::make_private_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let (certs, key) = match load(&dir) {
        Ok(v) => v,
        Err(e) => {
            if dir.join(CERT).exists() || dir.join(KEY).exists() {
                // Possibly the user's own certificate: never overwrite it.
                let kept: Vec<String> = [CERT, KEY]
                    .iter()
                    .filter_map(|f| crate::journal::set_aside(&dir, f))
                    .collect();
                crate::log(&format!(
                    "TLS files unusable ({e:#}), kept as {} in {}. The new certificate has \
                     another fingerprint: clients that pinned the old one will refuse it",
                    kept.join(" and "),
                    dir.display()
                ));
            }
            generate(&dir, listen)?;
            load(&dir)?
        }
    };
    tighten(&dir.join(CERT));
    tighten(&dir.join(KEY));
    serve(certs, key)
}

fn serve(certs: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> Result<Tls> {
    let first = certs.first().context("there is no certificate")?;
    let fingerprint = lb_remote::pin::fingerprint(first.as_ref());
    let made_of = (certs.clone(), key.clone_key());
    let provider = lb_remote::provider();
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("TLS setup")?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("TLS certificate/key pair")?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Tls {
        acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(cfg)),
        fingerprint,
        made_of,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn creates_once_private_and_stable() {
        let d = tempfile_dir();
        let a = load_or_create(&d, "0.0.0.0").unwrap();
        for f in [CERT, KEY] {
            let m = std::fs::metadata(d.join("tls").join(f)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600, "{f}");
        }
        let m = std::fs::metadata(d.join("tls")).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o700);
        let b = load_or_create(&d, "0.0.0.0").unwrap();
        assert_eq!(
            a.fingerprint, b.fingerprint,
            "cert must persist across restarts"
        );
        // Removing the files makes a new identity (clients must then refuse it).
        std::fs::remove_dir_all(d.join("tls")).unwrap();
        let c = load_or_create(&d, "0.0.0.0").unwrap();
        assert_ne!(a.fingerprint, c.fingerprint);
        // Damaged files are kept, not overwritten.
        std::fs::write(d.join("tls").join(CERT), b"damaged").unwrap();
        load_or_create(&d, "0.0.0.0").unwrap();
        let kept = d.join("tls").join(format!("{CERT}.bad"));
        assert_eq!(std::fs::read(kept).unwrap(), b"damaged");
        assert!(d.join("tls").join(format!("{KEY}.bad")).exists());
        // Wide permissions get tightened.
        std::fs::set_permissions(
            d.join("tls").join(KEY),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        load_or_create(&d, "0.0.0.0").unwrap();
        let m = std::fs::metadata(d.join("tls").join(KEY)).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn names() {
        let n = alt_names("10.1.2.3");
        assert!(n.contains(&"localhost".to_string()) && n.contains(&"10.1.2.3".to_string()));
        assert!(!alt_names("0.0.0.0").contains(&"0.0.0.0".to_string()));
    }

    fn tempfile_dir() -> lb_common::testdir::TestDir {
        lb_common::testdir::TestDir::new("tls")
    }
}
