//! Local Linux release tarballs for installing `ladybirdd` on a remote host (`lb ssh --install`).
//!
//! Never downloads anything: the tarball must already be on this machine, next to its
//! `.sha256` file (as `scripts/` and CI produce them), in one of [`search_dirs`].

use anyhow::{Context, Result, bail};
use std::io::Read;
use std::path::{Path, PathBuf};

/// A local tarball whose sha256 matched its `.sha256` file.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tarball: PathBuf,
    pub sha256: String,
    /// The top directory inside the tarball (`ladybird-<version>-<arch>-linux`).
    pub stem: String,
    pub size: u64,
}

/// `uname -m` → the arch in our tarball names.
pub fn linux_arch(uname_m: &str) -> Option<&'static str> {
    match uname_m.trim() {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" | "armv8l" => Some("aarch64"),
        _ => None,
    }
}

/// Where tarballs are looked for, in order: `$LADYBIRD_DIST`, `dist/` next to (or above) the
/// running binary (a source checkout's `target/*/`), `./dist`, `$LADYBIRD_HOME/dist`
/// (the cache), `~/.cache/ladybird/dist`.
pub fn search_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = std::env::var_os("LADYBIRD_DIST").filter(|d| !d.is_empty()) {
        v.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..3 {
            let Some(d) = dir else { break };
            v.push(d.join("dist"));
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        v.push(cwd.join("dist"));
    }
    if let Some(h) = home {
        v.push(h.join("dist"));
    }
    if let Some(h) = crate::ssh_config::home_dir() {
        v.push(h.join(".cache").join("ladybird").join("dist"));
    }
    let mut seen = Vec::new();
    v.retain(|p| {
        let keep = !seen.contains(p);
        seen.push(p.clone());
        keep
    });
    v
}

/// SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(ctx.finish().as_ref()))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Find `ladybird-<version>-<arch>-linux.tar.gz` and verify it against its `.sha256` file.
/// A tarball without a `.sha256`, or whose hash differs, is an error (never used).
pub fn find(dirs: &[PathBuf], version: &str, arch: &str) -> Result<Option<Release>> {
    let stem = format!("ladybird-{version}-{arch}-linux");
    let name = format!("{stem}.tar.gz");
    for d in dirs {
        let tarball = d.join(&name);
        if !tarball.is_file() {
            continue;
        }
        let sum_path = d.join(format!("{name}.sha256"));
        let sum = std::fs::read_to_string(&sum_path).with_context(|| {
            format!(
                "{} has no {} next to it; refusing to install an unverified tarball",
                tarball.display(),
                sum_path.display()
            )
        })?;
        let want = sum
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if want.len() != 64 || !want.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("{} is not a sha256 file", sum_path.display());
        }
        let got = sha256_file(&tarball)?;
        if got != want {
            bail!(
                "{} does not match {} (sha256 {got}, expected {want}); refusing to install it",
                tarball.display(),
                sum_path.display()
            );
        }
        let size = std::fs::metadata(&tarball)?.len();
        return Ok(Some(Release {
            tarball,
            sha256: got,
            stem,
            size,
        }));
    }
    Ok(None)
}

/// Remote script: read the tarball on stdin, check its sha256, unpack `bin/ladybirdd` and
/// `bin/lb` into `~/.local/bin`. Prints `LADYBIRD_BIN=<path>` or `LADYBIRD_ERROR=<why>`.
pub fn install_script(rel: &Release) -> String {
    // Only hex digits and our own fixed names are interpolated.
    let sha = &rel.sha256;
    let stem = crate::ssh::sq(&rel.stem);
    format!(
        r#"set -u
D="$HOME/.local/share/ladybird/install"
B="$HOME/.local/bin"
mkdir -p "$D" "$B" || {{ echo "LADYBIRD_ERROR=cannot create $D"; exit 5; }}
chmod 700 "$D"
T="$D/upload.$$.tar.gz"
cat > "$T" || {{ echo "LADYBIRD_ERROR=upload failed"; rm -f "$T"; exit 5; }}
if command -v sha256sum >/dev/null 2>&1; then S=$(sha256sum "$T" | cut -d' ' -f1)
elif command -v shasum >/dev/null 2>&1; then S=$(shasum -a 256 "$T" | cut -d' ' -f1)
elif command -v openssl >/dev/null 2>&1; then S=$(openssl dgst -sha256 "$T" | sed 's/.*= *//')
else echo "LADYBIRD_ERROR=no sha256sum, shasum or openssl on $(hostname) to verify the upload"; rm -f "$T"; exit 5; fi
if [ "$S" != "{sha}" ]; then echo "LADYBIRD_ERROR=uploaded tarball sha256 $S does not match {sha}"; rm -f "$T"; exit 5; fi
X="$D/x.$$"
rm -rf "$X"; mkdir -p "$X"
tar -xzf "$T" -C "$X" || {{ echo "LADYBIRD_ERROR=tar failed"; rm -rf "$T" "$X"; exit 5; }}
for f in ladybirdd lb; do
  if [ -f "$X/"{stem}"/bin/$f" ]; then
    cp -f "$X/"{stem}"/bin/$f" "$B/$f.new.$$" && chmod 755 "$B/$f.new.$$" && mv -f "$B/$f.new.$$" "$B/$f"
  fi
done
rm -rf "$T" "$X"
[ -x "$B/ladybirdd" ] || {{ echo "LADYBIRD_ERROR=the tarball has no bin/ladybirdd"; exit 5; }}
echo "LADYBIRD_BIN=$B/ladybirdd"
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_verifies() {
        let d = tempfile::tempdir().unwrap();
        let tb = d.path().join("ladybird-9.9.9-x86_64-linux.tar.gz");
        std::fs::write(&tb, b"payload").unwrap();
        let dirs = vec![d.path().join("none"), d.path().to_path_buf()];
        // No .sha256: refused.
        assert!(find(&dirs, "9.9.9", "x86_64").is_err());
        let sum = sha256_file(&tb).unwrap();
        std::fs::write(
            d.path().join("ladybird-9.9.9-x86_64-linux.tar.gz.sha256"),
            format!("{sum}  ladybird-9.9.9-x86_64-linux.tar.gz\n"),
        )
        .unwrap();
        let r = find(&dirs, "9.9.9", "x86_64").unwrap().unwrap();
        assert_eq!(r.sha256, sum);
        assert_eq!(r.stem, "ladybird-9.9.9-x86_64-linux");
        assert_eq!(r.size, 7);
        assert_eq!(find(&dirs, "9.9.9", "aarch64").unwrap(), None);
        // Tampered: refused.
        std::fs::write(&tb, b"payload!").unwrap();
        let e = find(&dirs, "9.9.9", "x86_64").unwrap_err();
        assert!(e.to_string().contains("does not match"), "{e}");
    }

    #[test]
    fn arch_names() {
        assert_eq!(linux_arch("x86_64\n"), Some("x86_64"));
        assert_eq!(linux_arch("arm64"), Some("aarch64"));
        assert_eq!(linux_arch("riscv64"), None);
    }

    #[test]
    fn sha256_known_value() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// Run the install script with /bin/sh against a real tarball built with `tar`.
    #[test]
    fn install_script_unpacks() {
        let d = tempfile::tempdir().unwrap();
        let stem = "ladybird-9.9.9-x86_64-linux";
        let src = d.path().join("src").join(stem).join("bin");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("ladybirdd"), "#!/bin/sh\necho hi\n").unwrap();
        std::fs::write(src.join("lb"), "#!/bin/sh\n").unwrap();
        let tb = d.path().join(format!("{stem}.tar.gz"));
        let ok = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&tb)
            .arg("-C")
            .arg(d.path().join("src"))
            .arg(stem)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let rel = Release {
            sha256: sha256_file(&tb).unwrap(),
            tarball: tb.clone(),
            stem: stem.into(),
            size: 0,
        };
        let home = d.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let run = |rel: &Release| {
            let o = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(install_script(rel))
                .env("HOME", &home)
                .stdin(std::fs::File::open(&tb).unwrap())
                .output()
                .unwrap();
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        let out = run(&rel);
        assert!(out.contains("LADYBIRD_BIN="), "{out}");
        assert!(home.join(".local/bin/ladybirdd").is_file());
        assert!(home.join(".local/bin/lb").is_file());
        let mut bad = rel.clone();
        bad.sha256 = "0".repeat(64);
        let out = run(&bad);
        assert!(
            out.contains("LADYBIRD_ERROR=uploaded tarball sha256"),
            "{out}"
        );
    }
}
