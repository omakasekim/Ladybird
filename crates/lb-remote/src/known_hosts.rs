//! OpenSSH `known_hosts` checking for the native SSH client, strict by design:
//!
//! - a key recorded for the host with the same algorithm but different bytes is a **mismatch**,
//!   and the connection is refused. The only way past it is an explicit [`replace`] (what
//!   `ssh-keygen -R` + accepting the new key does), which the GUI offers behind a typed
//!   confirmation and never as the default;
//! - a key marked `@revoked` is refused;
//! - an unknown host is never accepted silently: the caller shows [`fingerprint`] and asks.
//!
//! Lines may use comma-separated host patterns with `*`/`?` and `!` negation, `[host]:port` for
//! non-22 ports, and hashed names (`|1|salt|hmac`, HMAC-SHA1 as OpenSSH writes them).
//! `@cert-authority` lines are skipped (host certificates are not supported).

use crate::ssh_config::glob;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum HostKeyStatus {
    /// Recorded and identical.
    Known,
    /// No key of this algorithm is recorded. `others`: algorithms recorded for the host anyway.
    Unknown { others: Vec<String> },
    /// A different key of the same algorithm is recorded: refuse.
    Changed { path: PathBuf, line: usize },
    /// The key is marked `@revoked`: refuse.
    Revoked { path: PathBuf, line: usize },
}

/// The name known_hosts uses for `host:port`.
pub fn host_entry(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

/// `SHA256:<base64>` of the key blob, as `ssh-keygen -l` prints it.
pub fn fingerprint(blob: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, blob);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(d.as_ref()))
}

/// The algorithm name inside an SSH public key blob (`string algo, ...`).
pub fn blob_algorithm(blob: &[u8]) -> Option<&str> {
    let len = u32::from_be_bytes(blob.get(..4)?.try_into().ok()?) as usize;
    std::str::from_utf8(blob.get(4..4 + len)?).ok()
}

fn hashed_match(entry: &str, name: &str) -> bool {
    let mut parts = entry.split('|').skip(2);
    let (Some(salt), Some(hash)) = (parts.next(), parts.next()) else {
        return false;
    };
    let (Ok(salt), Ok(hash)) = (STANDARD.decode(salt), STANDARD.decode(hash)) else {
        return false;
    };
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    ring::hmac::verify(&key, name.as_bytes(), &hash).is_ok()
}

fn hosts_match(field: &str, name: &str) -> bool {
    let mut hit = false;
    for entry in field.split(',') {
        if entry.starts_with("|1|") {
            if hashed_match(entry, name) {
                hit = true;
            }
        } else if let Some(neg) = entry.strip_prefix('!') {
            if glob(neg, name) {
                return false;
            }
        } else if glob(entry, name) {
            hit = true;
        }
    }
    hit
}

/// Check the key `blob` for `host:port` against every file in `files` (missing files are empty).
pub fn check(files: &[PathBuf], host: &str, port: u16, blob: &[u8]) -> HostKeyStatus {
    let name = host_entry(host, port);
    let algo = blob_algorithm(blob).unwrap_or("");
    let mut known = false;
    let mut changed = None;
    let mut others = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let mut first = fields.next().unwrap_or("");
            let mut marker = None;
            if first.starts_with('@') {
                marker = Some(first);
                first = fields.next().unwrap_or("");
            }
            let (Some(kt), Some(key)) = (fields.next(), fields.next()) else {
                continue;
            };
            if marker == Some("@cert-authority") || !hosts_match(first, &name) {
                continue;
            }
            let Ok(rec) = STANDARD.decode(key) else {
                continue;
            };
            if marker == Some("@revoked") {
                if rec == blob {
                    return HostKeyStatus::Revoked {
                        path: path.clone(),
                        line: i + 1,
                    };
                }
                continue;
            }
            if marker.is_some() {
                continue;
            }
            let rec_algo = blob_algorithm(&rec).unwrap_or(kt);
            if rec == blob {
                known = true;
            } else if rec_algo == algo {
                changed.get_or_insert((path.clone(), i + 1));
            } else if !others.iter().any(|o| o == rec_algo) {
                others.push(rec_algo.to_string());
            }
        }
    }
    // A mismatch wins over a match elsewhere: two different keys of one type for one host means
    // someone edited the file, and refusing is the safe reading.
    if let Some((path, line)) = changed {
        HostKeyStatus::Changed { path, line }
    } else if known {
        HostKeyStatus::Known
    } else {
        HostKeyStatus::Unknown { others }
    }
}

/// The key algorithms recorded for `host:port`, in file order. The client asks the server for
/// these first, as OpenSSH does: a server has several host keys, and one that is not on record
/// would look like an unknown host (or hide that the recorded one changed).
pub fn recorded_algorithms(files: &[PathBuf], host: &str, port: u16) -> Vec<String> {
    let name = host_entry(host, port);
    let mut found: Vec<String> = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let hosts = fields.next().unwrap_or("");
            // Comments and @markers are not a key the server can prove.
            if hosts.is_empty() || hosts.starts_with(['#', '@']) || !hosts_match(hosts, &name) {
                continue;
            }
            let (Some(kt), Some(key)) = (fields.next(), fields.next()) else {
                continue;
            };
            let Ok(blob) = STANDARD.decode(key) else {
                continue;
            };
            let algo = blob_algorithm(&blob).unwrap_or(kt);
            if !found.iter().any(|f| f == algo) {
                found.push(algo.to_string());
            }
        }
    }
    found
}

/// Remove the recorded keys of `blob`'s algorithm for `host:port` that differ from `blob` (the
/// lines that make [`check`] say `Changed`), from every file in `files`, then record `blob` in
/// `learn_to`. Each edited file is kept as `<file>.old` first, as `ssh-keygen -R` does.
/// `@revoked` and `@cert-authority` lines are never touched. Returns the lines removed.
pub fn replace(
    files: &[PathBuf],
    host: &str,
    port: u16,
    blob: &[u8],
    learn_to: &Path,
) -> std::io::Result<usize> {
    let name = host_entry(host, port);
    let algo = blob_algorithm(blob)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad key blob"))?;
    let mut removed = 0;
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let mut kept = String::with_capacity(text.len());
        let mut n = 0;
        for line in text.lines() {
            let t = line.trim();
            let mut fields = t.split_whitespace();
            let first = fields.next().unwrap_or("");
            let drop = !t.is_empty()
                && !t.starts_with('#')
                && !first.starts_with('@')
                && hosts_match(first, &name)
                && match (fields.next(), fields.next().map(|k| STANDARD.decode(k))) {
                    (Some(kt), Some(Ok(rec))) => {
                        rec != blob && blob_algorithm(&rec).unwrap_or(kt) == algo
                    }
                    _ => false,
                };
            if drop {
                n += 1;
            } else {
                kept.push_str(line);
                kept.push('\n');
            }
        }
        if n > 0 {
            let mut old = path.as_os_str().to_owned();
            old.push(".old");
            crate::write_private(Path::new(&old), text.as_bytes())?;
            crate::write_private(path, kept.as_bytes())?;
            removed += n;
        }
    }
    learn(learn_to, host, port, blob)?;
    Ok(removed)
}

/// Append `host:port key` to `path` (created 0600, its directory 0700).
pub fn learn(path: &Path, host: &str, port: u16, blob: &[u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let algo = blob_algorithm(blob)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad key blob"))?;
    if let Some(dir) = path.parent() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            if !dir.exists() {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(dir)?;
            }
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    let mut needs_nl = false;
    if f.seek(SeekFrom::End(-1)).is_ok() {
        let mut b = [0u8; 1];
        f.read_exact(&mut b)?;
        needs_nl = b[0] != b'\n';
    }
    let line = format!(
        "{}{} {} {}\n",
        if needs_nl { "\n" } else { "" },
        host_entry(host, port),
        algo,
        STANDARD.encode(blob)
    );
    f.write_all(line.as_bytes())?;
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(algo: &str, body: &[u8]) -> Vec<u8> {
        let mut b = (algo.len() as u32).to_be_bytes().to_vec();
        b.extend_from_slice(algo.as_bytes());
        b.extend_from_slice(body);
        b
    }

    fn line(hosts: &str, b: &[u8]) -> String {
        format!(
            "{hosts} {} {}\n",
            blob_algorithm(b).unwrap(),
            STANDARD.encode(b)
        )
    }

    fn hashed(name: &str, salt: &[u8]) -> String {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, salt);
        let tag = ring::hmac::sign(&key, name.as_bytes());
        format!(
            "|1|{}|{}",
            STANDARD.encode(salt),
            STANDARD.encode(tag.as_ref())
        )
    }

    #[test]
    fn known_unknown_changed_revoked() {
        let d = tempfile::tempdir().unwrap();
        let kh = d.path().join("known_hosts");
        let a = blob("ssh-ed25519", b"AAAA");
        let b = blob("ssh-ed25519", b"BBBB");
        let r = blob("ecdsa-sha2-nistp256", b"RRRR");
        let mut text = String::from("# comment\n\n");
        text += &line("good,good.alias", &a);
        text += &line("[moved]:2222", &b);
        text += &line("*.wild,!no.wild", &a);
        text += &line(&hashed("hashed", b"salt-salt-salt-salt!"), &a);
        text += &line("otheralgo", &r);
        text += &format!("@revoked * {} {}\n", "ssh-ed25519", STANDARD.encode(&b));
        text += &format!("@cert-authority * ssh-ed25519 {}\n", STANDARD.encode(&b));
        std::fs::write(&kh, text).unwrap();
        let files = vec![d.path().join("missing"), kh.clone()];

        assert_eq!(check(&files, "good", 22, &a), HostKeyStatus::Known);
        assert_eq!(check(&files, "good.alias", 22, &a), HostKeyStatus::Known);
        assert_eq!(check(&files, "x.wild", 22, &a), HostKeyStatus::Known);
        assert_eq!(check(&files, "hashed", 22, &a), HostKeyStatus::Known);
        assert!(matches!(
            check(&files, "no.wild", 22, &a),
            HostKeyStatus::Unknown { .. }
        ));
        // Same name, other port: different entry.
        assert!(matches!(
            check(&files, "good", 2222, &a),
            HostKeyStatus::Unknown { .. }
        ));
        let c = blob("ssh-ed25519", b"CCCC");
        assert_eq!(
            check(&files, "good", 22, &c),
            HostKeyStatus::Changed {
                path: kh.clone(),
                line: 3
            }
        );
        assert!(matches!(
            check(&files, "moved", 2222, &c),
            HostKeyStatus::Changed { line: 4, .. }
        ));
        assert!(matches!(
            check(&files, "anything", 22, &b),
            HostKeyStatus::Revoked { line: 8, .. }
        ));
        assert_eq!(
            check(&files, "otheralgo", 22, &a),
            HostKeyStatus::Unknown {
                others: vec!["ecdsa-sha2-nistp256".into()]
            }
        );
    }

    #[test]
    fn recorded_algorithms_are_listed_once_and_only_for_the_host() {
        let d = tempfile::tempdir().unwrap();
        let kh = d.path().join("known_hosts");
        let ed = blob("ssh-ed25519", b"AAAA");
        let rsa = blob("ssh-rsa", b"BBBB");
        let ec = blob("ecdsa-sha2-nistp256", b"CCCC");
        let mut text = String::from("# host ssh-ed25519 AAAA\n");
        text += &line("host", &rsa);
        text += &line("other", &ed);
        text += &line(&hashed("host", b"salt-salt-salt-salt!"), &ec);
        text += &line("host", &rsa);
        text += &format!("@revoked host ssh-ed25519 {}\n", STANDARD.encode(&ed));
        text += "host ssh-ed25519 not-base64!\n";
        std::fs::write(&kh, text).unwrap();
        let files = vec![d.path().join("missing"), kh];
        assert_eq!(
            recorded_algorithms(&files, "host", 22),
            ["ssh-rsa", "ecdsa-sha2-nistp256"]
        );
        assert_eq!(recorded_algorithms(&files, "other", 22), ["ssh-ed25519"]);
        assert!(recorded_algorithms(&files, "host", 2222).is_empty());
    }

    #[test]
    fn learn_appends_and_then_matches() {
        let d = tempfile::tempdir().unwrap();
        let kh = d.path().join("sub").join("known_hosts");
        std::fs::create_dir_all(kh.parent().unwrap()).unwrap();
        std::fs::write(&kh, "existing ssh-ed25519 AAAA").unwrap(); // no trailing newline
        let k = blob("ssh-ed25519", b"key1");
        learn(&kh, "127.0.0.1", 2022, &k).unwrap();
        let text = std::fs::read_to_string(&kh).unwrap();
        assert!(text.ends_with('\n'));
        assert!(text.contains("\n[127.0.0.1]:2022 ssh-ed25519 "), "{text}");
        assert_eq!(
            check(std::slice::from_ref(&kh), "127.0.0.1", 2022, &k),
            HostKeyStatus::Known
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let fresh = d.path().join("fresh").join("kh");
            learn(&fresh, "h", 22, &k).unwrap();
            let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn replace_drops_only_the_changed_lines() {
        let d = tempfile::tempdir().unwrap();
        let kh = d.path().join("known_hosts");
        let old = blob("ssh-ed25519", b"OLD");
        let new = blob("ssh-ed25519", b"NEW");
        let other = blob("ecdsa-sha2-nistp256", b"EC");
        let mut text = String::from("# keep me\n");
        text += &line("box", &old);
        text += &line("box", &other);
        text += &line("[box]:2222", &old);
        text += &line(&hashed("box", b"salt-salt-salt-salt!"), &old);
        text += &format!("@revoked box ssh-ed25519 {}\n", STANDARD.encode(b"x"));
        text += &line("elsewhere", &old);
        std::fs::write(&kh, &text).unwrap();
        let files = vec![kh.clone()];
        assert!(matches!(
            check(&files, "box", 22, &new),
            HostKeyStatus::Changed { .. }
        ));
        assert_eq!(replace(&files, "box", 22, &new, &kh).unwrap(), 2);
        assert_eq!(check(&files, "box", 22, &new), HostKeyStatus::Known);
        let after = std::fs::read_to_string(&kh).unwrap();
        assert!(after.starts_with("# keep me\n"), "{after}");
        assert!(after.contains("[box]:2222 "), "other port kept");
        assert!(after.contains("elsewhere "), "other hosts kept");
        assert!(after.contains("@revoked box"), "markers kept");
        assert!(
            after.contains("ecdsa-sha2-nistp256"),
            "other key types kept"
        );
        let backup = d.path().join("known_hosts.old");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), text);
    }

    #[test]
    fn fingerprints_and_algorithms() {
        let k = blob("ssh-ed25519", b"x");
        assert_eq!(blob_algorithm(&k), Some("ssh-ed25519"));
        assert_eq!(blob_algorithm(b"\0\0\0\x09short"), None);
        let fp = fingerprint(&k);
        assert!(fp.starts_with("SHA256:") && !fp.ends_with('='), "{fp}");
        assert_eq!(fp.len(), 7 + 43);
        assert_eq!(host_entry("h", 22), "h");
        assert_eq!(host_entry("h", 2), "[h]:2");
    }
}
