//! A message that only one browser can read (RFC 8291, `aes128gcm` of RFC 8188), and the signature with which
//! the service that carries it knows who sends (VAPID, RFC 8292).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::error::Unspecified;
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::json;

/// The longest text: a message has to fit into 4096 bytes with its head, and services take no more.
pub const MAX_TEXT: usize = 3000;
/// Messages are filled up to a multiple of this, so that their length says nothing.
const STEP: usize = 1024;
/// The size of a record, as the head says it. There is only one.
const RECORD: u32 = 4096;
/// A point of P-256, not compressed: 4, x, y.
const POINT: usize = 65;
const AUTH: usize = 16;

/// What a browser gives to whoever may write to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reader {
    point: [u8; POINT],
    auth: [u8; AUTH],
}

impl Reader {
    /// From `p256dh` and `auth` of a subscription, as browsers write them.
    pub fn new(p256dh: &str, auth: &str) -> Option<Reader> {
        let bytes = |s: &str| B64.decode(s.trim_end_matches('=')).ok();
        let point: [u8; POINT] = bytes(p256dh)?.try_into().ok()?;
        let auth = bytes(auth)?.try_into().ok()?;
        (point[0] == 4).then_some(Reader { point, auth })
    }
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive<const N: usize>(
    salt: &[u8],
    secret: &[u8],
    info: &[&[u8]],
) -> Result<[u8; N], Unspecified> {
    let mut out = [0; N];
    Salt::new(HKDF_SHA256, salt)
        .extract(secret)
        .expand(info, Len(N))?
        .fill(&mut out)?;
    Ok(out)
}

/// The body of the request: head and text, for `to` alone.
pub fn seal(to: &Reader, text: &[u8]) -> Result<Vec<u8>, Unspecified> {
    let rng = SystemRandom::new();
    let mine = EphemeralPrivateKey::generate(&ECDH_P256, &rng)?;
    let mut point = [0; POINT];
    point.copy_from_slice(mine.compute_public_key()?.as_ref());
    let mut salt = [0; 16];
    rng.fill(&mut salt)?;
    let theirs = UnparsedPublicKey::new(&ECDH_P256, to.point);
    agree_ephemeral(mine, &theirs, |secret| {
        seal_with(to, &point, &salt, secret, text, STEP)
    })?
}

/// `point` is the public half of the key that gave `secret` together with the one of `to`.
/// `step`: fill the text up to a multiple of it.
fn seal_with(
    to: &Reader,
    point: &[u8; POINT],
    salt: &[u8; 16],
    secret: &[u8],
    text: &[u8],
    step: usize,
) -> Result<Vec<u8>, Unspecified> {
    if text.len() > MAX_TEXT {
        return Err(Unspecified);
    }
    let both: [&[u8]; 3] = [b"WebPush: info\0", &to.point, point];
    let secret: [u8; 32] = derive(&to.auth, secret, &both)?;
    let key: [u8; 16] = derive(salt, &secret, &[b"Content-Encoding: aes128gcm\0"])?;
    let nonce: [u8; 12] = derive(salt, &secret, &[b"Content-Encoding: nonce\0"])?;
    let mut sealed = text.to_vec();
    // It is the last record; zeros fill it up.
    sealed.push(2);
    sealed.resize(sealed.len().next_multiple_of(step), 0);
    LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key)?).seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut sealed,
    )?;
    let mut body = Vec::with_capacity(21 + POINT + sealed.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&RECORD.to_be_bytes());
    body.push(POINT as u8);
    body.extend_from_slice(point);
    body.extend_from_slice(&sealed);
    Ok(body)
}

/// The key pair of this server. A subscription belongs to it: no other sender can use it.
pub struct Sender {
    pair: EcdsaKeyPair,
}

impl Sender {
    /// A new one, as PKCS#8.
    pub fn generate() -> Result<Vec<u8>, Unspecified> {
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?;
        Ok(doc.as_ref().to_vec())
    }

    pub fn from_pkcs8(b: &[u8]) -> Option<Sender> {
        let rng = SystemRandom::new();
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, b, &rng)
            .ok()
            .map(|pair| Sender { pair })
    }

    /// What a browser wants to know before it subscribes.
    pub fn public(&self) -> String {
        B64.encode(self.pair.public_key().as_ref())
    }

    /// The header `Authorization` for a service (`https://host`), good until `expires` (Unix seconds).
    pub fn authorization(&self, origin: &str, expires: u64) -> Result<String, Unspecified> {
        // `sub` is whom a service asks when something is wrong with the sender. It is the program, never the user.
        let claims = json!({ "aud": origin, "exp": expires, "sub": "https://github.com/omakasekim/Ladybird" });
        let head = B64.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
        let token = format!("{head}.{}", B64.encode(claims.to_string()));
        let sign = self.pair.sign(&SystemRandom::new(), token.as_bytes())?;
        Ok(format!(
            "vapid t={token}.{}, k={}",
            B64.encode(sign.as_ref()),
            self.public()
        ))
    }
}

/// The other side, for tests: a browser that reads what it gets.
#[cfg(test)]
pub(super) mod browser {
    use super::*;

    pub struct Browser {
        mine: EphemeralPrivateKey,
        pub p256dh: String,
        pub auth: String,
    }

    impl Browser {
        pub fn new() -> Browser {
            let rng = SystemRandom::new();
            let mine = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
            let mut auth = [0; AUTH];
            rng.fill(&mut auth).unwrap();
            Browser {
                p256dh: B64.encode(mine.compute_public_key().unwrap().as_ref()),
                auth: B64.encode(auth),
                mine,
            }
        }

        /// Opens one message; the key is used up.
        pub fn open(self, body: &[u8]) -> Option<Vec<u8>> {
            let me = Reader::new(&self.p256dh, &self.auth)?;
            let (salt, rest) = body.split_at(16);
            let (size, rest) = rest.split_at(4);
            assert_eq!(size, RECORD.to_be_bytes());
            assert_eq!(usize::from(rest[0]), POINT);
            let (point, sealed) = rest[1..].split_at(POINT);
            let theirs = UnparsedPublicKey::new(&ECDH_P256, point.to_vec());
            agree_ephemeral(self.mine, &theirs, |secret| {
                let both: [&[u8]; 3] = [b"WebPush: info\0", &me.point, point];
                let secret: [u8; 32] = derive(&me.auth, secret, &both).ok()?;
                let key: [u8; 16] =
                    derive(salt, &secret, &[b"Content-Encoding: aes128gcm\0"]).ok()?;
                let nonce: [u8; 12] =
                    derive(salt, &secret, &[b"Content-Encoding: nonce\0"]).ok()?;
                let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).ok()?);
                let mut sealed = sealed.to_vec();
                let text = key
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce),
                        Aad::empty(),
                        &mut sealed,
                    )
                    .ok()?;
                let end = text.iter().rposition(|b| *b != 0)?;
                (text[end] == 2).then(|| text[..end].to_vec())
            })
            .ok()?
        }
    }
}

#[cfg(test)]
mod tests {
    use super::browser::Browser;
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey as Verifier};

    /// The example of RFC 8291, appendix A: the same keys, salt and text give the same bytes.
    #[test]
    fn the_example_of_the_rfc() {
        let to = Reader::new(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            "BTBZMqHH6r4Tts7J_aSIgg",
        )
        .unwrap();
        let bytes = |s: &str| B64.decode(s).unwrap();
        let body = seal_with(
            &to,
            &bytes("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8")
                .try_into()
                .unwrap(),
            &bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap(),
            &bytes("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            b"When I grow up, I want to be a watermelon",
            1,
        )
        .unwrap();
        assert_eq!(
            B64.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn only_the_browser_can_read_it() {
        let (me, other) = (Browser::new(), Browser::new());
        let to = Reader::new(&me.p256dh, &me.auth).unwrap();
        let text = "p3 기다립니다".as_bytes();
        let (one, two) = (seal(&to, text).unwrap(), seal(&to, text).unwrap());
        assert_ne!(one, two, "the same text twice is not the same message");
        assert!(!one.windows(text.len()).any(|w| w == text));
        assert_eq!(
            one.len(),
            seal(&to, b"").unwrap().len(),
            "the length says nothing"
        );
        let mut broken = two.clone();
        *broken.last_mut().unwrap() ^= 1;
        assert_eq!(other.open(&one), None);
        assert_eq!(me.open(&one).as_deref(), Some(text));
        let again = Browser::new();
        let to = Reader::new(&again.p256dh, &again.auth).unwrap();
        let mut broken = seal(&to, text).unwrap();
        *broken.last_mut().unwrap() ^= 1;
        assert_eq!(again.open(&broken), None);
        assert!(seal(&to, &[b'x'; MAX_TEXT]).unwrap().len() <= RECORD as usize);
        assert!(seal(&to, &[b'x'; MAX_TEXT + 1]).is_err());
    }

    #[test]
    fn keys_that_are_none_are_refused() {
        let b = Browser::new();
        assert!(
            Reader::new(&format!("{}=", b.p256dh), &b.auth).is_some(),
            "with padding"
        );
        let mut flat = B64.decode(&b.p256dh).unwrap();
        flat[0] = 2;
        for (p, a) in [
            ("", b.auth.as_str()),
            (b.p256dh.as_str(), ""),
            (b.p256dh.as_str(), "AAAA"),
            (b.auth.as_str(), b.auth.as_str()),
            ("%%%", b.auth.as_str()),
            (B64.encode(&flat).as_str(), b.auth.as_str()),
        ] {
            assert!(Reader::new(p, a).is_none(), "{p:?} {a:?}");
        }
        // It looks like a point, and lies on no curve.
        let to = Reader::new(&B64.encode([4; POINT]), &b.auth).unwrap();
        assert!(seal(&to, b"x").is_err());
    }

    #[test]
    fn a_service_can_check_who_sends() {
        let pkcs8 = Sender::generate().unwrap();
        let s = Sender::from_pkcs8(&pkcs8).unwrap();
        let header = s.authorization("https://push.example", 1234).unwrap();
        let (token, key) = header
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        assert_eq!(key, s.public());
        assert_eq!(
            key,
            Sender::from_pkcs8(&pkcs8).unwrap().public(),
            "it stays"
        );
        let (signed, sign) = token.rsplit_once('.').unwrap();
        let claims = B64.decode(signed.split_once('.').unwrap().1).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
        assert_eq!(claims["aud"], "https://push.example");
        assert_eq!(claims["exp"], 1234);
        let key = B64.decode(key).unwrap();
        let check = |text: &str| {
            Verifier::new(&ECDSA_P256_SHA256_FIXED, &key)
                .verify(text.as_bytes(), &B64.decode(sign).unwrap())
                .is_ok()
        };
        assert!(check(signed) && !check(&signed.replace('.', "x")));
        assert!(Sender::from_pkcs8(b"none").is_none());
    }
}
