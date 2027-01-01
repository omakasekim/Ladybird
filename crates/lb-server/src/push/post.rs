//! One HTTPS request to the service that carries the alerts of a browser. HTTP/1.1 without anything that is not needed
//! for it: no redirects, no proxies, no cookies, and nothing of the answer is kept but its number.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// For everything together: looking up the name, connecting, sending and the answer.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The most that is read of an answer's head.
const MAX_HEAD: usize = 16 * 1024;
/// The longest address a browser may give.
const MAX_URL: usize = 1024;

/// Where systems keep the certificates they trust: macOS, Debian, Fedora, openSUSE, NixOS.
const TRUSTED: &[&str] = &[
    "/etc/ssl/cert.pem",
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/certs/ca-bundle.crt",
];

/// The services that browsers use, and who runs them. Nothing is ever sent anywhere else: an address comes from a
/// page, and must not make this server talk to just anybody.
pub fn service(host: &str) -> Option<&'static str> {
    let under = |d: &str| {
        host.strip_suffix(d)
            .is_some_and(|h| h.ends_with('.') && h.len() > 1)
    };
    if under("push.apple.com") {
        Some("Apple")
    } else if host == "fcm.googleapis.com" {
        Some("Google")
    } else if under("push.services.mozilla.com") {
        Some("Mozilla")
    } else if under("notify.windows.com") {
        Some("Microsoft")
    } else {
        None
    }
}

/// `https://host/path`, as a browser gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    path: String,
}

impl Url {
    /// Only what can go into a request as it is, and only on the port of https.
    pub fn parse(s: &str) -> Option<Url> {
        let rest = s.strip_prefix("https://").filter(|_| s.len() <= MAX_URL)?;
        let (host, path) = rest.split_at(rest.find('/')?);
        let host = host.strip_suffix(":443").unwrap_or(host);
        let name = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b);
        let plain = |b: u8| b.is_ascii_graphic() && !b"#\"<>\\^`{|}".contains(&b);
        (!host.is_empty() && host.bytes().all(name) && path.bytes().all(plain)).then(|| Url {
            host: host.into(),
            path: path.into(),
        })
    }

    pub fn origin(&self) -> String {
        format!("https://{}", self.host)
    }
}

/// What a service said.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub code: u16,
    /// Not before so many seconds.
    pub retry_after: Option<u64>,
}

pub struct Post {
    tls: Arc<ClientConfig>,
    /// Tests: everything goes there.
    to: Option<std::net::SocketAddr>,
}

impl Post {
    /// With the certificates that this system trusts.
    pub fn new() -> Result<Post, String> {
        // Whoever names a file means that one and no other.
        let files = match std::env::var_os("SSL_CERT_FILE") {
            Some(f) => vec![PathBuf::from(f)],
            None => TRUSTED.iter().map(PathBuf::from).collect(),
        };
        let found = files.iter().map(|f| roots(f)).find(|r| !r.is_empty());
        Post::with(found.ok_or_else(|| none(&files))?, None)
    }

    pub(super) fn with(
        roots: RootCertStore,
        to: Option<std::net::SocketAddr>,
    ) -> Result<Post, String> {
        let ring = lb_remote::provider();
        let tls = ClientConfig::builder_with_provider(ring)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Post {
            tls: Arc::new(tls),
            to,
        })
    }

    /// Send `body` with these headers.
    pub async fn send(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Answer, String> {
        tokio::time::timeout(TIMEOUT, self.exchange(url, headers, body))
            .await
            .unwrap_or_else(|_| Err("no answer".into()))
            .map_err(|e| format!("{}: {e}", url.host))
    }

    async fn exchange(
        &self,
        url: &Url,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Answer, String> {
        let text = |e: std::io::Error| e.to_string();
        let tcp = match self.to {
            Some(a) => TcpStream::connect(a).await,
            None => TcpStream::connect((url.host.as_str(), 443)).await,
        };
        let name = ServerName::try_from(url.host.clone()).map_err(|e| e.to_string())?;
        let mut s = tokio_rustls::TlsConnector::from(self.tls.clone())
            .connect(name, tcp.map_err(text)?)
            .await
            .map_err(text)?;
        let mut req = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            url.path,
            url.host,
            body.len()
        );
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).await.map_err(text)?;
        s.write_all(body).await.map_err(text)?;
        s.flush().await.map_err(text)?;
        let mut got = Vec::new();
        loop {
            if let Some(a) = head(&got) {
                return a;
            }
            if got.len() > MAX_HEAD {
                return Err("the answer makes no sense".into());
            }
            let mut buf = [0; 2048];
            match s.read(&mut buf).await.map_err(text)? {
                0 => return Err("the connection was closed without an answer".into()),
                n => got.extend_from_slice(&buf[..n]),
            }
        }
    }
}

/// The system's list of certificates is nowhere.
fn none(files: &[PathBuf]) -> String {
    let files: Vec<_> = files.iter().map(|f| f.to_string_lossy()).collect();
    format!(
        "there is no list of certificates to trust in {}; name one with SSL_CERT_FILE in the environment of \
         ladybirdd",
        files.join(" or ")
    )
}

fn roots(file: &Path) -> RootCertStore {
    let mut all = RootCertStore::empty();
    let Ok(certs) = CertificateDer::pem_file_iter(file) else {
        return all;
    };
    // One that cannot be read is none that is trusted.
    all.add_parsable_certificates(certs.filter_map(Result::ok));
    all
}

/// The answer, once its head is complete.
fn head(got: &[u8]) -> Option<Result<Answer, String>> {
    let end = got.windows(4).position(|w| w == b"\r\n\r\n")?;
    let text = String::from_utf8_lossy(&got[..end]);
    let mut lines = text.split("\r\n");
    let code = lines
        .next()
        .and_then(|l| l.strip_prefix("HTTP/1."))
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|c| c.parse().ok())
        .filter(|c| (200..600).contains(c));
    let Some(code) = code else {
        return Some(Err("the answer makes no sense".into()));
    };
    let retry_after = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, v)| v.trim().parse().ok());
    Some(Ok(Answer { code, retry_after }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_services_of_browsers() {
        for (host, who) in [
            ("web.push.apple.com", Some("Apple")),
            ("fcm.googleapis.com", Some("Google")),
            ("updates.push.services.mozilla.com", Some("Mozilla")),
            ("wns2-par02p.notify.windows.com", Some("Microsoft")),
            ("push.apple.com", None),
            ("evilpush.apple.com", None),
            (".push.apple.com", None),
            ("fcm.googleapis.com.evil.example", None),
            ("storage.googleapis.com", None),
            ("localhost", None),
            ("", None),
        ] {
            assert_eq!(service(host), who, "{host}");
        }
    }

    #[test]
    fn addresses() {
        let u = Url::parse("https://fcm.googleapis.com/fcm/send/abc:DEF_-?x=1").unwrap();
        assert_eq!(u.origin(), "https://fcm.googleapis.com");
        assert_eq!(u.path, "/fcm/send/abc:DEF_-?x=1");
        assert_eq!(Url::parse("https://a.b:443/x").unwrap().host, "a.b");
        for bad in [
            "http://fcm.googleapis.com/x",
            "https://fcm.googleapis.com",
            "https:///x",
            "https://a.b:8443/x",
            "https://me@a.b/x",
            "https://A.b/x",
            "https://a.b/x y",
            "https://a.b/x\r\nHost: c",
            "https://a.b/한",
            "https://a.b/x#y",
            "",
        ] {
            assert_eq!(Url::parse(bad), None, "{bad:?}");
        }
        assert!(Url::parse(&format!("https://a.b/{}", "x".repeat(MAX_URL))).is_none());
    }

    #[test]
    fn answers() {
        let ok = |code, retry_after| Some(Ok(Answer { code, retry_after }));
        assert_eq!(
            head(b"HTTP/1.1 201 Created\r\nLocation: x\r\n\r\n"),
            ok(201, None)
        );
        assert_eq!(
            head(b"HTTP/1.1 429 Too Many\r\nretry-after: 30\r\n\r\nbody"),
            ok(429, Some(30))
        );
        assert_eq!(head(b"HTTP/1.1 410\r\n\r\n"), ok(410, None));
        assert_eq!(head(b"HTTP/1.1 201 Created\r\nLoca"), None);
        for bad in [
            "SSH-2.0-x\r\n\r\n",
            "HTTP/1.1 abc\r\n\r\n",
            "HTTP/1.1 7 x\r\n\r\n",
            "\r\n\r\n",
        ] {
            assert!(head(bad.as_bytes()).unwrap().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_list_of_certificates() {
        let d = lb_common::testdir::TestDir::new("roots");
        let file = d.join("ca.pem");
        assert!(roots(&file).is_empty());
        std::fs::write(&file, "no certificate").unwrap();
        assert!(roots(&file).is_empty());
        let one = rcgen::generate_simple_self_signed(vec!["x.example".into()]).unwrap();
        let broken = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        std::fs::write(&file, format!("{broken}{}", one.cert.pem())).unwrap();
        assert_eq!(
            roots(&file).len(),
            1,
            "a broken one does not spoil the rest"
        );
    }
}
