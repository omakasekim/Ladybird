//! Private key files (`IdentityFile`), in every format OpenSSH's `ssh-keygen` has written.
//!
//! russh reads OpenSSH's own format, PuTTY's, RSA PEM files and most of PKCS#8. This module adds
//! what it leaves out, and hands everything over to russh once it is in a form it knows:
//!
//! - **Encrypted PEM** ("EC PRIVATE KEY" and "RSA PRIVATE KEY" with a `DEK-Info` line): AES-128,
//!   AES-192 and AES-256 in CBC mode, and triple DES, which old versions used. The key comes from
//!   the passphrase with OpenSSL's `EVP_BytesToKey` (MD5, one round).
//! - **Encrypted PKCS#8** whose key derivation uses HMAC-SHA-1 (LibreSSL's default, so what macOS's
//!   `ssh-keygen -m PKCS8` writes) or whose cipher is triple DES.
//! - **ECDSA PKCS#8 with the whole curve written out** instead of its name (LibreSSL again).
//!
//! MD5, SHA-1 and triple DES are weak ways to protect a file. They are used here only to read
//! files that exist; nothing is ever written with them. Decrypted bytes are wiped after use.

use base64::Engine as _;
use pkcs8::der::asn1::{AnyRef, OctetStringRef, UintRef};
use pkcs8::der::{Decode as _, Reader as _, SliceReader, Tag, TagNumber, Tagged as _};
use pkcs8::{EncryptedPrivateKeyInfoRef, ObjectIdentifier, PrivateKeyInfoRef};
use russh::keys::PrivateKey;
use zeroize::Zeroizing;

/// Why a key file gave no key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyFileError {
    /// Encrypted, and no passphrase was given.
    Encrypted,
    WrongPassphrase,
    /// A private key, but not one this client can read. No passphrase helps.
    Unsupported(&'static str),
    NotAKey,
}

impl std::fmt::Display for KeyFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyFileError::Encrypted => f.write_str("encrypted"),
            KeyFileError::WrongPassphrase => f.write_str("wrong passphrase"),
            KeyFileError::Unsupported(why) => f.write_str(why),
            KeyFileError::NotAKey => f.write_str("not a private key file"),
        }
    }
}

impl std::error::Error for KeyFileError {}

/// `ssh-keygen -p` rewrites a key in OpenSSH's current format in place.
const FORMAT: KeyFileError = KeyFileError::Unsupported(
    "key file format not supported; `ssh-keygen -p -f` on it converts it",
);
const CIPHER: KeyFileError = KeyFileError::Unsupported(
    "the file's encryption is not supported; `ssh-keygen -p -f` on it converts it",
);
const CURVE: KeyFileError = KeyFileError::Unsupported("the key's curve is not one SSH uses");

type Bytes = Zeroizing<Vec<u8>>;

/// Read a private key. Without a passphrase an encrypted file gives [`KeyFileError::Encrypted`],
/// but only if a passphrase can open it.
pub fn read(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, KeyFileError> {
    let Some(pem) = Pem::find(text) else {
        // PuTTY's format is no PEM.
        return if text.trim_start().starts_with("PuTTY-User-Key-File-") {
            by_russh(text, passphrase)
        } else {
            Err(KeyFileError::NotAKey)
        };
    };
    match pem.label {
        "OPENSSH PRIVATE KEY" => by_russh(text, passphrase),
        "ENCRYPTED PRIVATE KEY" => {
            let der = pem.body()?;
            let Some(pass) = passphrase else {
                return Err(match openable(&der) {
                    Ok(()) => KeyFileError::Encrypted,
                    Err(e) => e,
                });
            };
            openable(&der)?;
            let info = EncryptedPrivateKeyInfoRef::try_from(&der[..]).map_err(|_| FORMAT)?;
            let doc = info
                .decrypt(pass)
                .map_err(|_| KeyFileError::WrongPassphrase)?;
            pkcs8_key(doc.as_bytes())
        }
        "PRIVATE KEY" => pkcs8_key(&pem.body()?),
        label @ ("EC PRIVATE KEY" | "RSA PRIVATE KEY") => {
            let Some(dek) = pem.dek() else {
                return by_russh(text, None);
            };
            let dek = dek?;
            let body = pem.body()?;
            let Some(pass) = passphrase else {
                return Err(KeyFileError::Encrypted);
            };
            let der = dek
                .decrypt(&body, pass)
                .ok_or(KeyFileError::WrongPassphrase)?;
            // A wrong passphrase leaves valid padding once in 256 times, but not a sequence that
            // ends where the data ends.
            if AnyRef::from_der(&der).map(|a| a.tag()) != Ok(Tag::Sequence) {
                return Err(KeyFileError::WrongPassphrase);
            }
            by_russh(&to_pem(label, &der), None)
        }
        l if l.ends_with("PRIVATE KEY") => Err(FORMAT),
        _ => Err(KeyFileError::NotAKey),
    }
}

fn by_russh(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, KeyFileError> {
    russh::keys::decode_secret_key(text, passphrase).map_err(|e| match e {
        russh::keys::Error::KeyIsEncrypted => KeyFileError::Encrypted,
        _ if passphrase.is_some() => KeyFileError::WrongPassphrase,
        _ => FORMAT,
    })
}

/// Whether some passphrase opens this encrypted PKCS#8 file: its scheme is one we can decrypt.
fn openable(der: &[u8]) -> Result<(), KeyFileError> {
    use pkcs8::pkcs5::EncryptionScheme;
    match EncryptedPrivateKeyInfoRef::try_from(der) {
        Ok(i) if matches!(i.encryption_algorithm, EncryptionScheme::Pbes2(_)) => Ok(()),
        // PBES1 and PKCS#12 schemes (single DES, RC2), and what the parser does not know.
        _ => Err(CIPHER),
    }
}

/// A key from decrypted (or never encrypted) PKCS#8.
fn pkcs8_key(der: &[u8]) -> Result<PrivateKey, KeyFileError> {
    let info = PrivateKeyInfoRef::try_from(der).map_err(|_| FORMAT)?;
    if info.algorithm.oid == EC_PUBLIC_KEY
        && let Some(params) = info.algorithm.parameters
        && params.tag() == Tag::Sequence
    {
        let curve = Curve::of(params).ok_or(CURVE)?;
        let sec1 = curve.named(info.private_key).ok_or(FORMAT)?;
        return by_russh(&to_pem("EC PRIVATE KEY", &sec1), None);
    }
    by_russh(&to_pem("PRIVATE KEY", der), None)
}

// --------------------------------------------------------------------- PEM

struct Pem<'a> {
    label: &'a str,
    lines: Vec<&'a str>,
}

impl<'a> Pem<'a> {
    fn find(text: &'a str) -> Option<Pem<'a>> {
        let mut lines = text.lines().map(str::trim_end);
        let label = lines.find_map(|l| l.strip_prefix("-----BEGIN ")?.strip_suffix("-----"))?;
        let lines = lines.take_while(|l| !l.starts_with("-----END ")).collect();
        Some(Pem { label, lines })
    }

    fn body(&self) -> Result<Bytes, KeyFileError> {
        let mut b64 = Zeroizing::new(String::new());
        // Headers have a colon, which base64 has not.
        for l in self.lines.iter().filter(|l| !l.contains(':')) {
            b64.push_str(l.trim());
        }
        base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map(Zeroizing::new)
            .map_err(|_| FORMAT)
    }

    /// The `DEK-Info` header of an encrypted file.
    fn dek(&self) -> Option<Result<Dek, KeyFileError>> {
        let value = self
            .lines
            .iter()
            .find_map(|l| l.strip_prefix("DEK-Info:"))?;
        Some(Dek::parse(value.trim()))
    }
}

fn to_pem(label: &str, der: &[u8]) -> Zeroizing<String> {
    let b64 = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(der));
    let mut s = Zeroizing::new(String::with_capacity(b64.len() + 2 * label.len() + 64));
    for part in [
        "-----BEGIN ",
        label,
        "-----\n",
        &b64,
        "\n-----END ",
        label,
        "-----\n",
    ] {
        s.push_str(part);
    }
    s
}

#[derive(Clone, Copy)]
enum Cipher {
    Aes128,
    Aes192,
    Aes256,
    Des3,
}

/// Cipher and IV of an encrypted PEM file.
struct Dek {
    cipher: Cipher,
    iv: Vec<u8>,
}

impl Dek {
    fn parse(value: &str) -> Result<Dek, KeyFileError> {
        let (name, iv) = value.split_once(',').ok_or(FORMAT)?;
        let (cipher, len) = match name.trim() {
            "AES-128-CBC" => (Cipher::Aes128, 16),
            "AES-192-CBC" => (Cipher::Aes192, 16),
            "AES-256-CBC" => (Cipher::Aes256, 16),
            "DES-EDE3-CBC" => (Cipher::Des3, 8),
            _ => return Err(CIPHER),
        };
        let hex = iv.trim().as_bytes();
        let iv: Option<Vec<u8>> = hex
            .chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
            .collect();
        match iv {
            Some(iv) if iv.len() == len && hex.len() == 2 * len => Ok(Dek { cipher, iv }),
            _ => Err(FORMAT),
        }
    }

    /// `None`: the padding is wrong, so the passphrase is.
    fn decrypt(&self, data: &[u8], pass: &str) -> Option<Bytes> {
        use cbc::cipher::block_padding::Pkcs7;
        use cbc::cipher::{BlockModeDecrypt as _, KeyIvInit as _};
        let mut buf = Zeroizing::new(data.to_vec());
        macro_rules! cbc {
            ($cipher:ty, $len:expr) => {{
                let key = self.key($len, pass);
                cbc::Decryptor::<$cipher>::new_from_slices(&key, &self.iv)
                    .ok()?
                    .decrypt_padded::<Pkcs7>(&mut buf)
                    .ok()?
                    .len()
            }};
        }
        let n = match self.cipher {
            Cipher::Aes128 => cbc!(aes::Aes128, 16),
            Cipher::Aes192 => cbc!(aes::Aes192, 24),
            Cipher::Aes256 => cbc!(aes::Aes256, 32),
            Cipher::Des3 => cbc!(des::TdesEde3, 24),
        };
        buf.truncate(n);
        Some(buf)
    }

    /// OpenSSL's `EVP_BytesToKey` with MD5 and one round; the salt is the start of the IV.
    fn key(&self, len: usize, pass: &str) -> Bytes {
        let mut key = Zeroizing::new(Vec::with_capacity(len + 16));
        while key.len() < len {
            let mut c = md5::Context::new();
            c.consume(&key[key.len().saturating_sub(16)..]);
            c.consume(pass.as_bytes());
            c.consume(&self.iv[..8]);
            key.extend_from_slice(&c.finalize().0);
        }
        key.truncate(len);
        key
    }
}

// ------------------------------------------------------------------ curves

const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");

/// `[1]` in an `ECPrivateKey`.
const PUBLIC_KEY: Tag = Tag::ContextSpecific {
    constructed: true,
    number: TagNumber(1),
};

/// A NIST curve, told by the prime of its field and its order.
struct Curve {
    /// Its name (an object identifier) in DER, tag and length included.
    name: &'static [u8],
    /// Bytes of a private key.
    len: usize,
    prime: &'static str,
    order: &'static str,
}

const CURVES: [Curve; 3] = [
    Curve {
        name: &[6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7],
        len: 32,
        prime: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
        order: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    },
    Curve {
        name: &[6, 5, 0x2b, 0x81, 4, 0, 0x22],
        len: 48,
        prime: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffe\
                ffffffff0000000000000000ffffffff",
        order: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf\
                581a0db248b0a77aecec196accc52973",
    },
    Curve {
        name: &[6, 5, 0x2b, 0x81, 4, 0, 0x23],
        len: 66,
        prime: "01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\
                ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\
                ffff",
        order: "01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff\
                fffa51868783bf2f966b7fcc0148f709a5d03bb5c9b8899c47aebb6fb71e9138\
                6409",
    },
];

impl Curve {
    /// Which curve these `ECParameters` (RFC 3279, 2.3.5) describe.
    fn of(params: AnyRef<'_>) -> Option<&'static Curve> {
        let hex = |u: UintRef<'_>| -> String {
            u.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
        };
        let mut r = SliceReader::new(params.value()).ok()?;
        let _version: u8 = r.decode().ok()?;
        let field: AnyRef<'_> = r.decode().ok()?;
        let _curve: AnyRef<'_> = r.decode().ok()?;
        let _base: &OctetStringRef = r.decode().ok()?;
        let order = hex(r.decode().ok()?);
        let mut f = SliceReader::new(field.value()).ok()?;
        let _kind: ObjectIdentifier = f.decode().ok()?;
        let prime = hex(f.decode().ok()?);
        CURVES.iter().find(|c| c.prime == prime && c.order == order)
    }

    /// The `ECPrivateKey` (RFC 5915) inside PKCS#8 does not name its curve, because the wrapping
    /// does. Write it again with the name. The public key goes along: russh compares it with the
    /// one it computes, which also shows a file with a changed curve.
    fn named(&self, key: &OctetStringRef) -> Option<Bytes> {
        let outer = AnyRef::from_der(key.as_bytes()).ok()?;
        if outer.tag() != Tag::Sequence {
            return None;
        }
        let mut r = SliceReader::new(outer.value()).ok()?;
        let _version: u8 = r.decode().ok()?;
        let secret: &OctetStringRef = r.decode().ok()?;
        let secret = secret.as_bytes();
        let mut padded = Zeroizing::new(vec![0u8; self.len]);
        let at = self.len.checked_sub(secret.len())?;
        padded[at..].copy_from_slice(secret);

        // Room for everything: a buffer that grows leaves a copy behind.
        let mut body = Zeroizing::new(Vec::with_capacity(key.as_bytes().len() + 2 * self.len));
        body.extend_from_slice(&[2, 1, 1]);
        put(&mut body, 0x04, &padded);
        put(&mut body, 0xa0, self.name);
        while !r.is_finished() {
            let field: AnyRef<'_> = r.decode().ok()?;
            if field.tag() == PUBLIC_KEY {
                put(&mut body, 0xa1, field.value());
            }
        }
        let mut out = Zeroizing::new(Vec::with_capacity(body.len() + 8));
        put(&mut out, 0x30, &body);
        Some(out)
    }
}

/// Append one DER element.
fn put(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    out.push(tag);
    let n = content.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = n.to_be_bytes();
        let from = bytes.iter().position(|&b| b != 0).unwrap_or(0);
        out.push(0x80 | (bytes.len() - from) as u8);
        out.extend_from_slice(&bytes[from..]);
    }
    out.extend_from_slice(content);
}

#[cfg(test)]
#[path = "keyfile_tests.rs"]
mod tests;
