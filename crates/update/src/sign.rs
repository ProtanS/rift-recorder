//! Release signatures: Ed25519 over a message that names the version, the zip's file name AND its SHA-256, so a signature
//! cannot be replayed onto another version or file, and a stolen GitHub account alone cannot ship an update.
//!
//!   message = "rift-recorder-update\nv1\n<version>\n<zip asset name>\n<sha256 hex of the zip>\n"
//!   asset   = <zip>.sig: base64 of the 64-byte signature, one line (more lines = more signatures, any one valid is enough)
//!
//! Two public keys are built in: PRIMARY signs releases; BACKUP exists for rotation (primary lost or leaked: sign with the backup,
//! ship a version whose PRIMARY is replaced). Private keys live only on jason-server (~/.config/rift-recorder/, tools/sign-release.sh).
use crate::error::{err, Error};
use crate::sha256::{hex, Sha256};

pub type Key = [u8; 32];

pub const PRIMARY: Key = [
    0xef, 0xf8, 0xfc, 0x85, 0xb0, 0xc8, 0x8d, 0xb2, 0xf8, 0xd3, 0x4a, 0x35, 0xde, 0xce, 0x02, 0x98, 0x54, 0x76, 0xa4, 0x85, 0xae, 0xce, 0x75, 0x35, 0xb9, 0xc5, 0x64, 0x6a, 0x62, 0x18, 0x39, 0x17,
];
pub const BACKUP: Key = [
    0x8e, 0xd4, 0xee, 0x59, 0x98, 0xcd, 0x49, 0xc9, 0xd0, 0x2d, 0x0b, 0x99, 0xbe, 0xbd, 0x4d, 0x86, 0x19, 0xe6, 0x17, 0xd0, 0x44, 0x2b, 0xbf, 0x1d, 0x63, 0x2d, 0xcf, 0xe1, 0x38, 0x12, 0xf8, 0x60,
];

/// First 16 hex digits of SHA-256(raw 32-byte key): what tools/sign-release.sh prints, to compare by eye.
pub fn fingerprint(k: &Key) -> String {
    let mut s = Sha256::new();
    s.update(k);
    hex(&s.finalize())[..16].to_string()
}

/// The keys an update may be signed by: the two built in, plus a test key ONLY if `test_key` (env RIFT_UPDATE_TEST_PUBKEY:
/// 64 hex digits) is given and valid. Never set in normal use.
pub fn trusted_keys(test_key: Option<&str>) -> Vec<Key> {
    let mut v = vec![PRIMARY, BACKUP];
    if let Some(t) = test_key.and_then(parse_hex_key) {
        v.push(t);
    }
    v
}

pub fn trusted_keys_from_env() -> Vec<Key> {
    trusted_keys(std::env::var("RIFT_UPDATE_TEST_PUBKEY").ok().as_deref())
}

fn parse_hex_key(s: &str) -> Option<Key> {
    let s = s.trim();
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut k = [0u8; 32];
    for i in 0..32 {
        k[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(k)
}

pub fn message(version: &str, zip_name: &str, sha256_hex: &str) -> Vec<u8> {
    format!("rift-recorder-update\nv1\n{version}\n{zip_name}\n{}\n", sha256_hex.to_ascii_lowercase()).into_bytes()
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn b64_encode(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = vec![];
    let (mut acc, mut bits, mut pad) = (0u32, 0, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            _ => return None,
        };
        if pad > 0 {
            return None; // data after padding
        }
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The .sig file: one base64 signature per non-empty line.
pub fn parse_sigs(text: &str) -> Result<Vec<[u8; 64]>, Error> {
    let text = text.trim_start_matches('\u{feff}');
    let mut out = vec![];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if out.len() >= 4 {
            return err("the .sig file has too many lines");
        }
        let Some(b) = b64_decode(line).and_then(|b| <[u8; 64]>::try_from(b).ok()) else { return err("the .sig file is not a base64 Ed25519 signature") };
        out.push(b);
    }
    if out.is_empty() {
        return err("the .sig file is empty");
    }
    Ok(out)
}

/// Ok(index of the key that signed) if any signature in `sig_text` verifies against any of `keys`.
pub fn verify(keys: &[Key], msg: &[u8], sig_text: &str) -> Result<usize, Error> {
    for sig in parse_sigs(sig_text)? {
        let sig = ed25519_compact::Signature::new(sig);
        for (i, k) in keys.iter().enumerate() {
            if let Ok(pk) = ed25519_compact::PublicKey::from_slice(k) {
                if pk.verify(msg, &sig).is_ok() {
                    return Ok(i);
                }
            }
        }
    }
    err("signature does not verify against any trusted key: update refused")
}

/// Verify the signature for exactly this release: version, zip name, zip hash.
pub fn verify_release(keys: &[Key], version: &str, zip_name: &str, sha256_hex: &str, sig_text: &str) -> Result<usize, Error> {
    verify(keys, &message(version, zip_name, sha256_hex), sig_text)
}

#[cfg(test)]
pub(crate) mod testkey {
    use super::*;
    /// A fixed test key pair (never trusted unless passed in explicitly).
    pub fn pair(n: u8) -> ed25519_compact::KeyPair {
        ed25519_compact::KeyPair::from_seed(ed25519_compact::Seed::new([n; 32]))
    }
    pub fn pubkey(n: u8) -> Key {
        *pair(n).pk
    }
    pub fn sign_release(n: u8, version: &str, zip_name: &str, sha: &str) -> String {
        let sig = pair(n).sk.sign(message(version, zip_name, sha), None);
        super::b64_encode(&*sig) + "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::testkey::*;
    use super::*;

    const SHA: &str = "dadacd76e186167ba366f9a7525bce7ea10d543f74e8b47b56964ca5734a4175";
    const ZIP: &str = "rift-recorder-v0.3.1-windows-x64.zip";

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap()).collect()
    }

    #[test]
    fn rfc8032_vectors() {
        // RFC 8032 section 7.1, TEST 1 (empty message) and TEST 2 (one byte 0x72)
        for (pk, msg, sig) in [
            ("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a", "", "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"),
            ("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c", "72", "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"),
        ] {
            let pk = ed25519_compact::PublicKey::from_slice(&unhex(pk)).unwrap();
            let sig = ed25519_compact::Signature::from_slice(&unhex(sig)).unwrap();
            pk.verify(unhex(msg), &sig).unwrap();
            assert!(pk.verify(b"x", &sig).is_err());
        }
    }

    #[test]
    fn openssl_signature_interop() {
        // made with: openssl pkeyutl -sign -rawin (throwaway key), the same tool tools/sign-release.sh uses
        let pk = parse_hex_key("5ab3615a9c0c14597d4b319cd45fd76ccfb476ae3f0fe04c3b444248e2f7aceb").unwrap();
        let sig = "8XAU7Hzt4QBiccWuMmNMVw99m/LiIoYeS4jxQsNR4pnKMSXtb/s9kXjpdl+7wt+Tigz2x6ohzqHRkWCj2Cm6Bg==\n";
        assert_eq!(verify_release(&[pk], "0.3.1", ZIP, SHA, sig).unwrap(), 0);
        assert!(verify_release(&[pk], "0.3.2", ZIP, SHA, sig).is_err());
    }

    #[test]
    fn good_signature_and_what_it_binds() {
        let keys = [pubkey(1)];
        let sig = sign_release(1, "0.3.1", ZIP, SHA);
        assert_eq!(verify_release(&keys, "0.3.1", ZIP, SHA, &sig).unwrap(), 0);
        assert!(verify_release(&keys, "0.3.2", ZIP, SHA, &sig).is_err(), "wrong version in the message");
        assert!(verify_release(&keys, "0.3.1", "rift-recorder-v0.3.2-windows-x64.zip", SHA, &sig).is_err(), "other file name");
        assert!(verify_release(&keys, "0.3.1", ZIP, &"0".repeat(64), &sig).is_err(), "tampered zip (different hash)");
        assert_eq!(verify_release(&keys, "0.3.1", ZIP, &SHA.to_uppercase(), &sig).unwrap(), 0, "hex case does not matter");
    }

    #[test]
    fn wrong_key_and_keys_built_in() {
        let sig = sign_release(2, "0.3.1", ZIP, SHA);
        assert!(verify_release(&[pubkey(1)], "0.3.1", ZIP, SHA, &sig).is_err(), "wrong key");
        assert!(verify_release(&trusted_keys(None), "0.3.1", ZIP, SHA, &sig).is_err(), "unknown key is not trusted by default");
        assert_eq!(trusted_keys(None), vec![PRIMARY, BACKUP]);
        assert_ne!(PRIMARY, BACKUP);
    }

    #[test]
    fn backup_key_is_accepted_and_test_key_only_with_the_env_value() {
        // simulate "signed by the BACKUP": trust list built the same way but with a stand-in for it in slot 1
        let sig_backup = sign_release(3, "0.3.1", ZIP, SHA);
        assert_eq!(verify_release(&[pubkey(9), pubkey(3)], "0.3.1", ZIP, SHA, &sig_backup).unwrap(), 1, "second key accepted");
        let tk = hex(&pubkey(4));
        let sig_test = sign_release(4, "0.3.1", ZIP, SHA);
        assert!(verify_release(&trusted_keys(None), "0.3.1", ZIP, SHA, &sig_test).is_err(), "test key rejected without the env var");
        assert_eq!(verify_release(&trusted_keys(Some(&tk)), "0.3.1", ZIP, SHA, &sig_test).unwrap(), 2, "accepted with it");
        assert_eq!(trusted_keys(Some("garbage")).len(), 2, "a malformed test key adds nothing");
        assert_eq!(trusted_keys(Some(&tk[..62])).len(), 2);
    }

    #[test]
    fn sig_file_parsing() {
        let good = sign_release(1, "0.3.1", ZIP, SHA);
        let two = format!("{}{}", sign_release(2, "0.3.1", ZIP, SHA), good);
        assert_eq!(verify_release(&[pubkey(1)], "0.3.1", ZIP, SHA, &two).unwrap(), 0, "any line may match");
        assert_eq!(verify_release(&[pubkey(1)], "0.3.1", ZIP, SHA, &format!("\u{feff}{}\r\n", good.trim())).unwrap(), 0);
        for bad in ["", "\n", "AAAA", "not base64 !!", &good.trim()[..40], &format!("{}A", good.trim()), &format!("{0}{0}{0}{0}{0}", good)] {
            assert!(verify_release(&[pubkey(1)], "0.3.1", ZIP, SHA, bad).is_err(), "{bad:?}");
        }
        // flipped bit in the signature
        let mut raw = b64_decode(good.trim()).unwrap();
        raw[10] ^= 1;
        assert!(verify_release(&[pubkey(1)], "0.3.1", ZIP, SHA, &b64_encode(&raw)).is_err());
    }

    #[test]
    fn signature_made_by_tools_sign_release_sh_verifies() {
        // RR_SCRIPT_OUT=<dir> tools/sign-release.sh ... leaves sig.b64, pub.hex, sha, id ("<version> <zip name>"); skipped otherwise
        let Ok(d) = std::env::var("RR_SCRIPT_OUT") else { return };
        let rd = |n: &str| std::fs::read_to_string(std::path::Path::new(&d).join(n)).unwrap();
        let pk = parse_hex_key(&rd("pub.hex")).unwrap();
        let id = rd("id");
        let (ver, zip) = id.trim().split_once(' ').unwrap();
        assert_eq!(verify_release(&[pk], ver, zip, rd("sha").trim(), &rd("sig.b64")).unwrap(), 0);
        assert!(verify_release(&[pk], "9.9.9", zip, rd("sha").trim(), &rd("sig.b64")).is_err());
    }

    #[test]
    fn base64_roundtrip() {
        for n in 0..40usize {
            let d: Vec<u8> = (0..n).map(|i| (i * 31 + 7) as u8).collect();
            assert_eq!(b64_decode(&b64_encode(&d)).unwrap(), d);
        }
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_encode(b"Ma"), "TWE=");
    }

    #[test]
    fn fingerprints_are_16_hex_and_differ() {
        assert_eq!(fingerprint(&PRIMARY).len(), 16);
        assert_ne!(fingerprint(&PRIMARY), fingerprint(&BACKUP));
    }
}
