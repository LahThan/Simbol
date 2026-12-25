//! What a release says about its setup file, and whether to believe it: only
//! with a signature of the project's own key (scripts/sign-update.ps1).

use serde::Deserialize;
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALG_HANDLE, BCRYPT_ECDSA_PUBLIC_P256_MAGIC, BCRYPT_FLAGS, BCRYPT_KEY_HANDLE, BCRYPT_SHA256_ALG_HANDLE,
    BCryptDestroyKey, BCryptHash, BCryptImportKeyPair, BCryptVerifySignature,
};

/// The key's public half: X and Y, in hex.
const KEY: &str = include_str!("../../res/update-key.txt");
/// A setup file is about 2 MB; nothing near this is one.
const MAX_SIZE: u64 = 30 * 1024 * 1024;

pub type Version = [u32; 3];

/// "1.2.3"; anything else isn't a release's number.
pub fn version_of(s: &str) -> Option<Version> {
    let parts: Vec<u32> = s.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// This program's own.
pub fn current() -> Version {
    version_of(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

#[derive(Deserialize)]
struct Raw {
    version: String,
    size: u64,
    sha256: String,
    signature: String,
}

/// A believed offer of a newer version.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: String,
    size: u64,
    sha256: String,
}

fn signed_text(r: &Raw) -> String {
    format!("Simbol update\n{}\n{}\n{}", r.version, r.size, r.sha256)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim().as_bytes();
    (s.len() % 2 == 0).then_some(())?;
    s.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_ALG_HANDLE(BCRYPT_SHA256_ALG_HANDLE.0), None, data, &mut out) }.is_ok().then_some(out)
}

fn signed_by(key: &str, text: &[u8], signature: &str) -> bool {
    let (Some(point), Some(sig), Some(hash)) = (unhex(key), unhex(signature), sha256(text)) else { return false };
    if point.len() != 64 || sig.len() != 64 {
        return false;
    }
    let blob = [&BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes()[..], &32u32.to_le_bytes(), &point].concat();
    unsafe {
        let mut k = BCRYPT_KEY_HANDLE::default();
        if BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, None, BCRYPT_ECCPUBLIC_BLOB, &mut k, &blob, 0).is_err() {
            return false;
        }
        let good = BCryptVerifySignature(k, None, &hash, &sig, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(k);
        good
    }
}

/// The offer in `json`, if it is the project's own.
fn believed(json: serde_json::Value) -> Option<Raw> {
    let r: Raw = serde_json::from_value(json).ok()?;
    (r.size <= MAX_SIZE && signed_by(KEY, signed_text(&r).as_bytes(), &r.signature)).then_some(r)
}

/// What became of a look at the newest release.
#[derive(Debug, PartialEq)]
pub enum Found {
    Newer(Offer),
    Latest,
    /// Not signed by the project, or not an offer at all.
    Refused,
}

pub fn read(json: serde_json::Value, now: Version) -> Found {
    match believed(json) {
        None => Found::Refused,
        Some(r) => match version_of(&r.version) {
            Some(v) if v > now => Found::Newer(Offer { version: r.version, size: r.size, sha256: r.sha256 }),
            Some(_) => Found::Latest,
            None => Found::Refused,
        },
    }
}

impl Offer {
    /// `file` is the very setup file the offer is about.
    pub fn matches(&self, file: &[u8]) -> bool {
        file.len() as u64 == self.size && sha256(file).is_some_and(|h| unhex(&self.sha256).as_deref() == Some(&h[..]))
    }
}

/// Made by sign-update.ps1 for a file with the words "not a program".
#[cfg(test)]
pub const SIGNED: &str = r#"{"version":"0.0.1","size":13,"sha256":"677c93aa613cf4ca6ad3b1083a7bbec27e691668a5eecb02e08a93ff55049589","signature":"442aa2c1b7df6d5315118b4d0398e1f618d26c39e3568541255d2645a19b5d632083260768b504a0c567cb53195d81cf2172eba748dd7de9ba6294ee71c54385"}"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn look(text: &str, now: Version) -> Found {
        read(serde_json::from_str(text).unwrap(), now)
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(version_of("1.10.0") > version_of("1.9.9"));
        assert!(version_of("1.0").is_none() && version_of("1.0.0-beta").is_none() && version_of("").is_none());
        assert_ne!(current(), [0, 0, 0]);
    }

    #[test]
    fn a_signed_offer_is_taken_only_when_it_is_newer() {
        let Found::Newer(o) = look(SIGNED, [0, 0, 0]) else { panic!("refused") };
        assert_eq!(o.version, "0.0.1");
        assert!(o.matches(b"not a program"));
        assert!(!o.matches(b"not a programm") && !o.matches(b"not a prograM"));
        assert_eq!(look(SIGNED, [0, 0, 1]), Found::Latest);
        assert_eq!(look(SIGNED, [1, 0, 0]), Found::Latest);
    }

    #[test]
    fn a_changed_offer_is_refused() {
        assert_eq!(look(&SIGNED.replace("0.0.1", "9.0.0"), [0, 0, 0]), Found::Refused);
        assert_eq!(look(&SIGNED.replace("\"size\":13", "\"size\":14"), [0, 0, 0]), Found::Refused);
        assert_eq!(look(&SIGNED.replace("\"signature\":\"", "\"signature\":\"00"), [0, 0, 0]), Found::Refused);
        assert_eq!(look("[]", [0, 0, 0]), Found::Refused);
    }
}
