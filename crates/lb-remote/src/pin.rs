//! TLS certificate pinning with trust on first use, the way SSH treats host keys.
//!
//! The first time a client talks to `host:port` over wss:// it records the SHA-256 fingerprint of the
//! server's certificate in `$LADYBIRD_HOME/known_servers.json`. Later connections must present the same
//! certificate or they are refused with a clear error. A fingerprint given up front (`--fingerprint`,
//! servers.json) replaces trust on first use. Chain and name checks are irrelevant for a pinned
//! self-signed certificate; the handshake signature is still verified, so only the key holder passes.

use anyhow::{Context, Result, anyhow, bail};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const KNOWN_FILE: &str = "known_servers.json";

/// `sha256:<64 lowercase hex>` of a DER certificate.
pub fn fingerprint(der: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, der);
    let mut s = String::with_capacity(7 + 64);
    s.push_str("sha256:");
    for b in d.as_ref() {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Accept `sha256:AB:CD...`, `SHA256:abcd...` or bare hex; return the canonical form.
pub fn normalize(fp: &str) -> Option<String> {
    let t = fp.trim();
    let hex = match t.split_once(':') {
        Some((alg, rest)) if alg.eq_ignore_ascii_case("sha256") => rest,
        _ => t,
    };
    let hex: String = hex
        .chars()
        .filter(|c| *c != ':')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("sha256:{hex}"))
}

/// Short form for messages: first 16 hex digits.
pub fn short(fp: &str) -> &str {
    fp.get(..7 + 16).unwrap_or(fp)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Known {
    pub fingerprint: String,
    #[serde(default)]
    pub added_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct KnownFile {
    #[serde(default = "one")]
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, Known>,
}

fn one() -> u32 {
    1
}

/// `$LADYBIRD_HOME/known_servers.json`: `{ "version": 1, "servers": { "host:port": { "fingerprint", "added_at" } } }`.
pub struct KnownServers {
    path: PathBuf,
    file: KnownFile,
}

impl KnownServers {
    pub fn load(home: &Path) -> Result<KnownServers> {
        let path = home.join(KNOWN_FILE);
        let file = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)
                .with_context(|| format!("{} is corrupt; fix or remove it", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => KnownFile {
                version: 1,
                servers: BTreeMap::new(),
            },
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(KnownServers { path, file })
    }

    pub fn get(&self, host_port: &str) -> Option<&Known> {
        self.file.servers.get(host_port)
    }

    pub fn list(&self) -> impl Iterator<Item = (&String, &Known)> {
        self.file.servers.iter()
    }

    pub fn insert(&mut self, host_port: &str, fingerprint: &str) {
        self.file.servers.insert(
            host_port.to_string(),
            Known {
                fingerprint: fingerprint.to_string(),
                added_at: crate::now_s(),
            },
        );
    }

    pub fn remove(&mut self, host_port: &str) -> bool {
        self.file.servers.remove(host_port).is_some()
    }

    pub fn save(&self) -> Result<()> {
        let data = serde_json::to_vec_pretty(&self.file)?;
        crate::write_private(&self.path, &data)
            .with_context(|| format!("writing {}", self.path.display()))
    }
}

/// What the certificate must be.
#[derive(Clone, Debug, PartialEq)]
pub enum Expect {
    /// Nothing known yet: accept and remember (trust on first use).
    FirstUse,
    /// From known_servers.json.
    Pinned(String),
    /// Given explicitly by the user or servers.json; also stored on success.
    Given(String),
}

/// rustls verifier that checks the certificate fingerprint against [`Expect`] and records what it saw.
#[derive(Debug)]
pub struct PinVerifier {
    expect: Expect,
    seen: Mutex<Option<String>>,
    provider: Arc<CryptoProvider>,
}

impl PinVerifier {
    pub fn seen(&self) -> Option<String> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity.as_ref());
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fp.clone());
        match &self.expect {
            Expect::FirstUse => Ok(ServerCertVerified::assertion()),
            Expect::Pinned(want) | Expect::Given(want) if *want == fp => {
                Ok(ServerCertVerified::assertion())
            }
            _ => Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Everything a client needs for one wss:// connection attempt.
pub struct TlsPlan {
    pub host_port: String,
    pub config: Arc<ClientConfig>,
    pub verifier: Arc<PinVerifier>,
    pub server_name: ServerName<'static>,
    home: PathBuf,
}

/// Build the plan for `host:port`. `given` (a fingerprint from the user or servers.json) wins over
/// known_servers.json; with neither, the first certificate seen is trusted and pinned by [`TlsPlan::commit`].
pub fn plan(home: &Path, host: &str, host_port: &str, given: Option<&str>) -> Result<TlsPlan> {
    let expect = match given {
        Some(g) => Expect::Given(
            normalize(g).ok_or_else(|| anyhow!("bad fingerprint {g:?}: want sha256:<64 hex>"))?,
        ),
        None => match KnownServers::load(home)?.get(host_port) {
            Some(k) => Expect::Pinned(k.fingerprint.clone()),
            None => Expect::FirstUse,
        },
    };
    let provider = crate::provider();
    let verifier = Arc::new(PinVerifier {
        expect,
        seen: Mutex::new(None),
        provider: provider.clone(),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("TLS setup")?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_no_client_auth();
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let server_name = match bare.parse::<std::net::IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(bare.to_string())
            .unwrap_or_else(|_| ServerName::try_from("ladybird.invalid").expect("static name")),
    };
    Ok(TlsPlan {
        host_port: host_port.to_string(),
        config: Arc::new(config),
        verifier,
        server_name,
        home: home.to_path_buf(),
    })
}

impl TlsPlan {
    pub fn expect(&self) -> &Expect {
        &self.verifier.expect
    }

    /// After a successful handshake: pin the certificate when it was first use or given explicitly.
    /// Returns the fingerprint when it was newly written.
    pub fn commit(&self) -> Result<Option<String>> {
        let Some(seen) = self.verifier.seen() else {
            bail!("TLS handshake finished without a certificate");
        };
        match &self.verifier.expect {
            Expect::Pinned(_) => Ok(None),
            Expect::FirstUse | Expect::Given(_) => {
                // Serialize read-modify-write across processes (two `lb` pinning at once).
                std::fs::create_dir_all(&self.home)?;
                let lock = std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(self.home.join("known_servers.lock"))?;
                lock.lock()?;
                let mut ks = KnownServers::load(&self.home)?;
                if ks.get(&self.host_port).map(|k| k.fingerprint.as_str()) == Some(seen.as_str()) {
                    return Ok(None);
                }
                ks.insert(&self.host_port, &seen);
                ks.save()?;
                Ok(Some(seen))
            }
        }
    }

    /// Turn a handshake failure into a clear message. A fingerprint mismatch is spelled out SSH-style.
    pub fn explain(&self, err: &dyn std::fmt::Display) -> anyhow::Error {
        let seen = self.verifier.seen();
        match (&self.verifier.expect, seen) {
            (Expect::Pinned(want) | Expect::Given(want), Some(got)) if *want != got => {
                let src = if matches!(self.verifier.expect, Expect::Pinned(_)) {
                    format!("pinned in {}", self.home.join(KNOWN_FILE).display())
                } else {
                    "given".to_string()
                };
                anyhow!(
                    "TLS certificate of {hp} does NOT match the {src} fingerprint.\n  \
                     expected: {want}\n  presented: {got}\n\
                     Someone may be intercepting this connection, or the server's certificate was \
                     regenerated (its tls/ directory was removed).\n\
                     Check the fingerprint on the server (`lb server status`), then if the change is \
                     expected run: lb known forget {hp}",
                    hp = self.host_port
                )
            }
            _ => anyhow!("TLS handshake with {} failed: {err}", self.host_port),
        }
    }

    /// True when the last handshake failed because of a fingerprint mismatch (never retry those blindly).
    pub fn mismatch(&self) -> bool {
        match (&self.verifier.expect, self.verifier.seen()) {
            (Expect::Pinned(w) | Expect::Given(w), Some(g)) => *w != g,
            _ => false,
        }
    }
}

/// Blocking TLS stream for synchronous clients (`lb`).
pub type SyncTls = rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>;

/// Run the TLS handshake on a connected socket; pins on first use.
pub fn connect_sync(plan: &TlsPlan, mut tcp: std::net::TcpStream) -> Result<SyncTls> {
    let mut conn = rustls::ClientConnection::new(plan.config.clone(), plan.server_name.clone())
        .map_err(|e| plan.explain(&e))?;
    while conn.is_handshaking() {
        if let Err(e) = conn.complete_io(&mut tcp) {
            return Err(plan.explain(&e));
        }
    }
    plan.commit()?;
    Ok(rustls::StreamOwned::new(conn, tcp))
}

/// TLS stream type for tokio clients.
#[cfg(feature = "tokio")]
pub type TokioTls = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

/// Async TLS handshake for tokio clients (GUI); pins on first use.
#[cfg(feature = "tokio")]
pub async fn connect_tokio(
    plan: &TlsPlan,
    tcp: tokio::net::TcpStream,
) -> Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
    let connector = tokio_rustls::TlsConnector::from(plan.config.clone());
    let s = connector
        .connect(plan.server_name.clone(), tcp)
        .await
        .map_err(|e| plan.explain(&e))?;
    plan.commit()?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        let hex = "ab".repeat(32);
        let want = format!("sha256:{hex}");
        assert_eq!(normalize(&want).as_deref(), Some(want.as_str()));
        assert_eq!(
            normalize(&hex.to_uppercase()).as_deref(),
            Some(want.as_str())
        );
        let colons: Vec<String> = (0..32).map(|_| "AB".to_string()).collect();
        assert_eq!(
            normalize(&format!("SHA256:{}", colons.join(":"))).as_deref(),
            Some(want.as_str())
        );
        assert_eq!(normalize("sha256:abc"), None);
        assert_eq!(normalize(&"zz".repeat(32)), None);
        assert_eq!(fingerprint(b"").len(), 71);
        assert_eq!(
            fingerprint(b"abc"),
            "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn known_roundtrip_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let mut k = KnownServers::load(d.path()).unwrap();
        assert!(k.get("h:1").is_none());
        k.insert("h:1", &fingerprint(b"x"));
        k.save().unwrap();
        let mode = std::fs::metadata(d.path().join(KNOWN_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let mut k = KnownServers::load(d.path()).unwrap();
        assert_eq!(k.get("h:1").unwrap().fingerprint, fingerprint(b"x"));
        assert!(k.remove("h:1"));
        assert!(!k.remove("h:1"));
        std::fs::write(d.path().join(KNOWN_FILE), b"{nope").unwrap();
        assert!(KnownServers::load(d.path()).is_err());
    }

    #[test]
    fn plan_prefers_given_then_known() {
        let d = tempfile::tempdir().unwrap();
        let p = plan(d.path(), "h", "h:1", None).unwrap();
        assert_eq!(p.expect(), &Expect::FirstUse);
        let mut k = KnownServers::load(d.path()).unwrap();
        k.insert("h:1", &fingerprint(b"x"));
        k.save().unwrap();
        let p = plan(d.path(), "h", "h:1", None).unwrap();
        assert_eq!(p.expect(), &Expect::Pinned(fingerprint(b"x")));
        let p = plan(d.path(), "h", "h:1", Some(&fingerprint(b"y"))).unwrap();
        assert_eq!(p.expect(), &Expect::Given(fingerprint(b"y")));
        assert!(plan(d.path(), "h", "h:1", Some("nope")).is_err());
    }
}
