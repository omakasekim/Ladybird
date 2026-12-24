//! `/app`: the browser client (crates/lb-web), embedded in the binary (cargo feature `web`,
//! default on). Assets are stored gzipped (built by `crates/lb-web/build.sh`) and served with a
//! strict CSP: everything from this origin, nothing third-party, no inline script or style.
//!
//! The page itself is public (it holds no secret). The token lives in the URL fragment
//! (`/app/#token=…`), which browsers never send to the server, and reaches `/ws` in the
//! `Sec-WebSocket-Protocol` header, never in a URL, so it is not logged anywhere.
//! See docs/web.md.

/// Subprotocol the web client offers next to its token (`lb.token.<token>`).
pub const SUBPROTOCOL: &str = "ladybird";
/// Prefix of the subprotocol entry that carries the token.
pub const TOKEN_PROTOCOL_PREFIX: &str = "lb.token.";

/// (path, content type, gzipped bytes)
#[cfg(feature = "web")]
const ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "index.html",
        "text/html; charset=utf-8",
        include_bytes!("../../lb-web/dist/index.html.gz"),
    ),
    (
        "app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../lb-web/dist/app.js.gz"),
    ),
    (
        "app.css",
        "text/css; charset=utf-8",
        include_bytes!("../../lb-web/dist/app.css.gz"),
    ),
    (
        "lb_web.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../lb-web/dist/lb_web.js.gz"),
    ),
    (
        "lb_web_bg.wasm",
        "application/wasm",
        include_bytes!("../../lb-web/dist/lb_web_bg.wasm.gz"),
    ),
    (
        "icon.svg",
        "image/svg+xml",
        include_bytes!("../../lb-web/dist/icon.svg.gz"),
    ),
    (
        "manifest.json",
        "application/manifest+json",
        include_bytes!("../../lb-web/dist/manifest.json.gz"),
    ),
    // The offline app shell: caches the files above, never terminal data (docs/web.md).
    (
        "sw.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../lb-web/dist/sw.js.gz"),
    ),
    (
        "icon-192.png",
        "image/png",
        include_bytes!("../../lb-web/dist/icon-192.png.gz"),
    ),
    (
        "icon-512.png",
        "image/png",
        include_bytes!("../../lb-web/dist/icon-512.png.gz"),
    ),
];

#[cfg(not(feature = "web"))]
const ASSETS: &[(&str, &str, &[u8])] = &[];

/// Is the web client compiled in and not switched off (`LADYBIRD_WEB=0`)?
pub fn enabled() -> bool {
    !ASSETS.is_empty() && std::env::var("LADYBIRD_WEB").map_or(true, |v| v != "0")
}

/// Is `path` one of ours (`/app`, `/app/`, `/app/<file>`)?
pub fn is_app_path(path: &str) -> bool {
    path == "/app" || path.starts_with("/app/")
}

/// Find an asset for a request path under `/app`.
pub fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    let name = match path.strip_prefix("/app") {
        Some("") | Some("/") => "index.html",
        Some(rest) => rest.strip_prefix('/')?,
        None => return None,
    };
    ASSETS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, ct, b)| (*ct, *b))
}

/// A `Host` header value safe to echo into a header (CSP, Location): hostname or IP literal
/// plus an optional port, nothing else.
pub fn clean_host(host: Option<&str>) -> Option<&str> {
    let h = host?.trim();
    let ok = !h.is_empty()
        && h.len() <= 255
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']'));
    ok.then_some(h)
}

/// The Content-Security-Policy for every `/app` response. `connect-src` names the WebSocket
/// origin explicitly as well as `'self'` (older Safari does not map `'self'` to ws/wss).
pub fn csp(host: Option<&str>, secure: bool) -> String {
    let ws = match clean_host(host) {
        Some(h) if secure => format!(" wss://{h}"),
        Some(h) => format!(" ws://{h}"),
        None => String::new(),
    };
    format!(
        "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
         img-src 'self'; manifest-src 'self'; worker-src 'self'; connect-src 'self'{ws}; \
         base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'"
    )
}

/// Security headers shared by every `/app` response (each line ends in CRLF).
pub fn security_headers(host: Option<&str>, secure: bool) -> String {
    format!(
        "Content-Security-Policy: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cross-Origin-Opener-Policy: same-origin\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         Permissions-Policy: camera=(), microphone=(), geolocation=(), interest-cohort=()\r\n",
        csp(host, secure)
    )
}

/// Does an `Accept-Encoding` header allow gzip?
pub fn accepts_gzip(v: Option<&str>) -> bool {
    v.is_some_and(|v| {
        v.split(',').any(|e| {
            let mut it = e.split(';');
            let name = it.next().unwrap_or("").trim();
            let q0 = it.any(|p| {
                p.trim()
                    .strip_prefix("q=")
                    .is_some_and(|q| q.trim().parse::<f32>().is_ok_and(|q| q == 0.0))
            });
            (name.eq_ignore_ascii_case("gzip") || name == "*") && !q0
        })
    })
}

/// Build the full HTTP response for an asset. Bodies are gzipped; a client that refuses gzip
/// gets them inflated.
pub fn response(path: &str, host: Option<&str>, secure: bool, gzip_ok: bool) -> Vec<u8> {
    let Some((ctype, gz)) = asset(path) else {
        let body = b"not found\n";
        let mut out = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n{}Cache-Control: no-store\r\nConnection: close\r\n\r\n",
            body.len(),
            security_headers(host, secure)
        )
        .into_bytes();
        out.extend_from_slice(body);
        return out;
    };
    let inflated;
    let (body, enc): (&[u8], &str) = if gzip_ok {
        (gz, "Content-Encoding: gzip\r\n")
    } else {
        inflated = gunzip(gz).unwrap_or_default();
        (&inflated, "")
    };
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{enc}Vary: Accept-Encoding\r\n{}Cache-Control: no-cache\r\nConnection: close\r\n\r\n",
        body.len(),
        security_headers(host, secure)
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

/// Plain-text request from the network while TLS is on: send the browser to https.
pub fn redirect_https(path: &str, host: Option<&str>) -> Option<Vec<u8>> {
    let h = clean_host(host)?;
    let p = if path == "/app" { "/app/" } else { path };
    // Only our own fixed paths are echoed: no open redirect through odd request targets.
    asset(p)?;
    Some(
        format!(
            "HTTP/1.1 308 Permanent Redirect\r\nLocation: https://{h}{p}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        )
        .into_bytes(),
    )
}

/// Send the browser to the page. Its URLs are relative, so that they work under any path a proxy
/// serves it at, and need the slash at the end of `/app/`. `prefix` is from the owner's list
/// (hosts.rs), never from the request. The fragment with the token stays with the browser.
pub fn redirect_app(prefix: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {prefix}/app/\r\nReferrer-Policy: no-referrer\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

/// Same-origin check for the web client's WebSocket: the page was served by this listener, so
/// its `Origin` is exactly `http(s)://<Host>`. A cross-site page sends its own origin and is
/// refused; DNS rebinding is stopped earlier by `net::host_allowed` on loopback listeners.
pub fn same_origin(origin: Option<&str>, host: Option<&str>, secure: bool) -> bool {
    let (Some(o), Some(h)) = (origin, clean_host(host)) else {
        return false;
    };
    let scheme = if secure { "https://" } else { "http://" };
    let o = o.trim();
    o.len() == scheme.len() + h.len()
        && o[..scheme.len()].eq_ignore_ascii_case(scheme)
        && o[scheme.len()..].eq_ignore_ascii_case(h)
}

/// Token and protocol from `Sec-WebSocket-Protocol: ladybird, lb.token.<token>`.
/// Returns (token, whether `ladybird` was offered).
pub fn protocol_token(header: Option<&str>) -> (Option<&str>, bool) {
    let Some(h) = header else {
        return (None, false);
    };
    let mut token = None;
    let mut offered = false;
    for p in h.split(',').map(str::trim) {
        if p == SUBPROTOCOL {
            offered = true;
        } else if let Some(t) = p.strip_prefix(TOKEN_PROTOCOL_PREFIX) {
            token = Some(t);
        }
    }
    (token, offered)
}

fn gunzip(gz: &[u8]) -> Option<Vec<u8>> {
    // RFC 1952: 10-byte header (we write no optional fields), deflate data, 8-byte trailer.
    if gz.len() < 18 || gz[0] != 0x1f || gz[1] != 0x8b || gz[2] != 8 {
        return None;
    }
    let flg = gz[3];
    let mut i = 10;
    if flg & 4 != 0 {
        let xlen = u16::from_le_bytes([*gz.get(i)?, *gz.get(i + 1)?]) as usize;
        i += 2 + xlen;
    }
    for bit in [8u8, 16] {
        if flg & bit != 0 {
            i += gz.get(i..)?.iter().position(|&b| b == 0)? + 1;
        }
    }
    if flg & 2 != 0 {
        i += 2;
    }
    miniz_oxide::inflate::decompress_to_vec(gz.get(i..gz.len().checked_sub(8)?)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(is_app_path("/app"));
        assert!(is_app_path("/app/app.js"));
        assert!(!is_app_path("/apps"));
        if enabled() {
            assert_eq!(asset("/app").map(|a| a.0), Some("text/html; charset=utf-8"));
            assert_eq!(
                asset("/app/").map(|a| a.0),
                Some("text/html; charset=utf-8")
            );
            assert_eq!(
                asset("/app/lb_web_bg.wasm").map(|a| a.0),
                Some("application/wasm")
            );
        }
        assert!(asset("/app/../server.json").is_none());
        assert!(asset("/app/x/../../etc/passwd").is_none());
        assert!(asset("/app//index.html").is_none());
    }

    #[test]
    fn origin_rules() {
        let h = Some("localhost:7711");
        assert!(same_origin(Some("http://localhost:7711"), h, false));
        assert!(!same_origin(Some("https://localhost:7711"), h, false));
        assert!(same_origin(Some("https://localhost:7711"), h, true));
        assert!(!same_origin(Some("http://localhost:7712"), h, false));
        assert!(!same_origin(Some("http://evil.example"), h, false));
        assert!(!same_origin(Some("null"), h, false));
        assert!(!same_origin(None, h, false));
        assert!(!same_origin(Some("http://localhost:7711"), None, false));
        assert!(!same_origin(Some("http://a b"), Some("a b"), false));
    }

    #[test]
    fn protocol_header() {
        assert_eq!(
            protocol_token(Some("ladybird, lb.token.abc")),
            (Some("abc"), true)
        );
        assert_eq!(protocol_token(Some("chat")), (None, false));
        assert_eq!(protocol_token(None), (None, false));
    }

    #[test]
    fn csp_is_strict() {
        let c = csp(Some("my-mac:7711"), true);
        assert!(c.starts_with("default-src 'none';"));
        assert!(c.contains("connect-src 'self' wss://my-mac:7711;"));
        assert!(!c.contains("unsafe-inline"));
        assert!(!c.contains("http"));
        // A hostile Host can't inject directives.
        assert!(!csp(Some("x; script-src *"), true).contains("script-src *"));
    }

    #[test]
    fn gzip_negotiation() {
        assert!(accepts_gzip(Some("gzip, deflate, br")));
        assert!(accepts_gzip(Some("br;q=1.0, gzip;q=0.8")));
        assert!(!accepts_gzip(Some("gzip;q=0")));
        assert!(!accepts_gzip(Some("identity")));
        assert!(!accepts_gzip(None));
        if enabled() {
            let r = response("/app/app.css", Some("localhost"), false, false);
            let s = String::from_utf8_lossy(&r);
            assert!(s.starts_with("HTTP/1.1 200 OK"));
            assert!(!s.contains("Content-Encoding"));
        }
    }

    #[test]
    fn redirect_only_known_paths() {
        assert!(redirect_https("/app", Some("h:1")).is_some());
        assert!(redirect_https("/app/nope", Some("h:1")).is_none());
        assert!(redirect_https("/app", Some("evil\r\nX: y")).is_none());
    }
}
