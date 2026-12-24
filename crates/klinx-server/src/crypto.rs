//! The server's cryptography, in one place.
//!
//! Graviola needs no C compiler and matches the provider the pipeline engine
//! uses. It aborts on processors without the instructions it depends on, so
//! `ready` must succeed before anything else here is called.

use graviola::{aead::AesGcm, signing::rsa::VerifyingKey};
use std::sync::Once;

/// Check the processor and choose the TLS provider for this process.
pub(crate) fn ready() -> Result<(), &'static str> {
    #[cfg(target_arch = "x86_64")]
    {
        macro_rules! need {
            ($($name:tt),*) => {$(
                if !std::arch::is_x86_feature_detected!($name) {
                    return Err(concat!("this processor lacks the required `", $name, "` instructions"));
                }
            )*};
        }
        need!(
            "aes",
            "pclmulqdq",
            "ssse3",
            "bmi1",
            "bmi2",
            "adx",
            "avx",
            "avx2"
        );
    }
    #[cfg(target_arch = "aarch64")]
    {
        macro_rules! need {
            ($($name:tt),*) => {$(
                if !std::arch::is_aarch64_feature_detected!($name) {
                    return Err(concat!("this processor lacks the required `", $name, "` instructions"));
                }
            )*};
        }
        need!("neon", "aes", "pmull", "sha2");
    }
    static PROVIDER: Once = Once::new();
    PROVIDER.call_once(|| {
        // Only an earlier choice by this process can make this fail, and any
        // installed provider is usable.
        let _ = rustls_graviola::default_provider().install_default();
    });
    Ok(())
}

pub(crate) fn random(out: &mut [u8]) -> Option<()> {
    graviola::random::fill(out).ok()
}

/// Keeps provider tokens encrypted in memory under a key that never leaves
/// the process.
pub(crate) struct Sealer(AesGcm);

impl Sealer {
    pub(crate) fn new() -> Option<Self> {
        ready().ok()?;
        let mut key = [0; 32];
        random(&mut key)?;
        let sealer = Self(AesGcm::new(&key));
        key.fill(0);
        // Without a use of the cleared key the compiler may drop the clearing.
        std::hint::black_box(&key);
        Some(sealer)
    }

    /// Encrypt in place, append the tag and return the fresh nonce.
    pub(crate) fn seal(&self, context: &[u8], bytes: &mut Vec<u8>) -> Option<[u8; 12]> {
        let mut nonce = [0; 12];
        random(&mut nonce)?;
        let mut tag = [0; 16];
        self.0.encrypt(&nonce, context, bytes, &mut tag);
        bytes.extend_from_slice(&tag);
        Some(nonce)
    }

    /// Decrypt in place. Returns nothing unless the tag and context match.
    pub(crate) fn open<'a>(
        &self,
        nonce: &[u8; 12],
        context: &[u8],
        bytes: &'a mut [u8],
    ) -> Option<&'a [u8]> {
        let split = bytes.len().checked_sub(16)?;
        let (sealed, tag) = bytes.split_at_mut(split);
        self.0.decrypt(nonce, context, sealed, tag).ok()?;
        Some(sealed)
    }
}

/// Verify an RS256 signature against a key's big-endian modulus and exponent.
/// Accepts 2048 to 8192-bit keys. The signature must be as long as the modulus.
pub(crate) fn verify_rs256(n: &[u8], e: &[u8], message: &[u8], signature: &[u8]) -> bool {
    // The library accepts any nonzero exponent. Even and unit exponents are
    // not valid RSA keys, and leading zeroes are not the minimal JWK form.
    let minimal = |v: &[u8]| v.first().is_some_and(|b| *b != 0);
    if signature.len() != n.len()
        || !minimal(n)
        || !minimal(e)
        || e.len() > 4
        || e == [1]
        || e.last().is_none_or(|b| b % 2 == 0)
    {
        return false;
    }
    let mut body = integer(n);
    body.extend(integer(e));
    VerifyingKey::from_pkcs1_der(&element(0x30, &body))
        .is_ok_and(|key| key.verify_pkcs1_sha256(signature, message).is_ok())
}

fn integer(value: &[u8]) -> Vec<u8> {
    // A set top bit would read as negative without the padding byte.
    let mut padded = Vec::with_capacity(value.len() + 1);
    if value[0] & 0x80 != 0 {
        padded.push(0);
    }
    padded.extend_from_slice(value);
    element(2, &padded)
}

fn element(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let length = body.len().to_be_bytes();
    let length = &length[length.iter().take_while(|b| **b == 0).count()..];
    if body.len() >= 0x80 {
        out.push(0x80 | length.len() as u8);
    }
    out.extend_from_slice(length);
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use graviola::signing::rsa::{KeySize, SigningKey};

    #[test]
    fn sealed_bytes_need_the_same_key_context_and_nonce() {
        let sealer = Sealer::new().unwrap();
        let mut sealed = b"token".to_vec();
        let nonce = sealer.seal(b"session", &mut sealed).unwrap();
        assert_eq!(sealed.len(), 5 + 16);
        assert_ne!(&sealed[..5], b"token");
        assert_eq!(
            sealer.open(&nonce, b"session", &mut sealed.clone()),
            Some(&b"token"[..])
        );
        assert!(sealer.open(&nonce, b"other", &mut sealed.clone()).is_none());
        assert!(
            sealer
                .open(&[0; 12], b"session", &mut sealed.clone())
                .is_none()
        );
        assert!(
            Sealer::new()
                .unwrap()
                .open(&nonce, b"session", &mut sealed.clone())
                .is_none()
        );
        for i in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[i] ^= 1;
            assert!(sealer.open(&nonce, b"session", &mut changed).is_none());
        }
        assert!(sealer.open(&nonce, b"session", &mut [0; 15]).is_none());
        assert_ne!(nonce, sealer.seal(b"session", &mut sealed).unwrap());
    }

    /// Read the two integers back out of a PKCS#1 public key.
    fn parts(der: &[u8]) -> (Vec<u8>, Vec<u8>) {
        fn take(input: &[u8]) -> (&[u8], &[u8]) {
            let (len, at) = match input[1] {
                n if n < 0x80 => (n as usize, 2),
                n => {
                    let k = (n & 0x7f) as usize;
                    (
                        input[2..2 + k].iter().fold(0, |a, b| a << 8 | *b as usize),
                        2 + k,
                    )
                }
            };
            input[at..].split_at(len)
        }
        let strip = |v: &[u8]| v[usize::from(v[0] == 0)..].to_vec();
        let (n, rest) = take(take(der).0);
        (strip(n), strip(take(rest).0))
    }

    #[test]
    fn rs256_accepts_only_the_exact_key_message_and_signature() {
        ready().unwrap();
        let key = SigningKey::generate(KeySize::Rsa2048).unwrap();
        let mut buffer = [0; 1024];
        let der = key.public_key().to_pkcs1_der(&mut buffer).unwrap().to_vec();
        let (n, e) = parts(&der);
        assert_eq!((n.len(), &e[..]), (256, &[1, 0, 1][..]));
        // Our encoding of the parts is the library's own encoding.
        let mut body = integer(&n);
        body.extend(integer(&e));
        assert_eq!(element(0x30, &body), der);

        let mut buffer = [0; 256];
        let signature = key
            .sign_pkcs1_sha256(&mut buffer, b"message")
            .unwrap()
            .to_vec();
        assert!(verify_rs256(&n, &e, b"message", &signature));
        assert!(!verify_rs256(&n, &e, b"massage", &signature));
        assert!(!verify_rs256(&n, &e, b"message", &signature[1..]));
        assert!(!verify_rs256(&n, &e, b"message", &[]));
        let mut changed = signature.clone();
        changed[200] ^= 1;
        assert!(!verify_rs256(&n, &e, b"message", &changed));
        let zero = |v: &[u8]| [&[0], v].concat();
        assert!(!verify_rs256(&n, &e, b"message", &zero(&signature)));
        assert!(!verify_rs256(&zero(&n), &e, b"message", &zero(&signature)));
        assert!(!verify_rs256(&zero(&n), &e, b"message", &signature));
        assert!(!verify_rs256(&n, &zero(&e), b"message", &signature));
        assert!(!verify_rs256(&n[..128], &e, b"message", &signature));
        for bad in [&[][..], &[0], &[1], &[2], &[1, 0, 0], &[1, 0, 0, 0, 1]] {
            assert!(!verify_rs256(&n, bad, b"message", &signature));
        }
        assert!(!verify_rs256(&[], &e, b"message", &signature));
    }
}
