//! Minimal AES-256 (decrypt only) in ECB mode, hand-written so the crate has no dependencies.
//! Verified against the FIPS-197 appendix C.3 known-answer vector (see tests). Not constant time:
//! it is only used to read a replay key that sits in plain text in the same file.

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ (if x & 0x80 != 0 { 0x1b } else { 0 })
}

const fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    let mut i = 0;
    while i < 8 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
        i += 1;
    }
    p
}

/// S-box computed at compile time: multiplicative inverse in GF(2^8) followed by the affine map.
const fn make_sbox() -> [u8; 256] {
    let mut s = [0u8; 256];
    let mut x = 0usize;
    while x < 256 {
        // inverse by brute force (const fn, runs at compile time only)
        let mut inv = 0u8;
        if x != 0 {
            let mut y = 1usize;
            while y < 256 {
                if gmul(x as u8, y as u8) == 1 {
                    inv = y as u8;
                    break;
                }
                y += 1;
            }
        }
        let b = inv;
        let v = b ^ b.rotate_left(1) ^ b.rotate_left(2) ^ b.rotate_left(3) ^ b.rotate_left(4) ^ 0x63;
        s[x] = v;
        x += 1;
    }
    s
}

const fn make_inv(s: &[u8; 256]) -> [u8; 256] {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[s[i] as usize] = i as u8;
        i += 1;
    }
    inv
}

const fn make_mul(k: u8) -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = gmul(i as u8, k);
        i += 1;
    }
    t
}

const MUL: [[u8; 256]; 6] = [make_mul(2), make_mul(3), make_mul(9), make_mul(11), make_mul(13), make_mul(14)];

#[inline]
fn gm(x: u8, k: u8) -> u8 {
    match k {
        1 => x,
        2 => MUL[0][x as usize],
        3 => MUL[1][x as usize],
        9 => MUL[2][x as usize],
        11 => MUL[3][x as usize],
        13 => MUL[4][x as usize],
        _ => MUL[5][x as usize],
    }
}

const SBOX: [u8; 256] = make_sbox();
const INV_SBOX: [u8; 256] = make_inv(&SBOX);

pub struct Aes256 {
    rk: [[u8; 16]; 15],
}

impl Aes256 {
    pub fn new(key: &[u8; 32]) -> Self {
        // key expansion: 60 words
        let mut w = [[0u8; 4]; 60];
        for i in 0..8 {
            w[i].copy_from_slice(&key[i * 4..i * 4 + 4]);
        }
        let mut rcon = 1u8;
        for i in 8..60 {
            let mut t = w[i - 1];
            if i % 8 == 0 {
                t = [SBOX[t[1] as usize] ^ rcon, SBOX[t[2] as usize], SBOX[t[3] as usize], SBOX[t[0] as usize]];
                rcon = xtime(rcon);
            } else if i % 8 == 4 {
                t = [SBOX[t[0] as usize], SBOX[t[1] as usize], SBOX[t[2] as usize], SBOX[t[3] as usize]];
            }
            for k in 0..4 {
                w[i][k] = w[i - 8][k] ^ t[k];
            }
        }
        let mut rk = [[0u8; 16]; 15];
        for r in 0..15 {
            for c in 0..4 {
                rk[r][c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c]);
            }
        }
        Aes256 { rk }
    }

    /// Encrypt one block (only used by the tests to build fixtures).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn encrypt_block(&self, b: &mut [u8; 16]) {
        add(b, &self.rk[0]);
        for r in 1..15 {
            for x in b.iter_mut() {
                *x = SBOX[*x as usize];
            }
            shift_rows(b);
            if r != 14 {
                mix(b, [2, 3, 1, 1]);
            }
            add(b, &self.rk[r]);
        }
    }

    pub fn decrypt_block(&self, b: &mut [u8; 16]) {
        add(b, &self.rk[14]);
        for r in (0..14).rev() {
            inv_shift_rows(b);
            for x in b.iter_mut() {
                *x = INV_SBOX[*x as usize];
            }
            add(b, &self.rk[r]);
            if r != 0 {
                mix(b, [14, 11, 13, 9]);
            }
        }
    }

    /// ECB-decrypt `data` (length must be a multiple of 16) and strip PKCS#7 padding.
    pub fn decrypt_ecb_pkcs7(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() || data.len() % 16 != 0 {
            return None;
        }
        let mut out = data.to_vec();
        for chunk in out.chunks_exact_mut(16) {
            let mut b = [0u8; 16];
            b.copy_from_slice(chunk);
            self.decrypt_block(&mut b);
            chunk.copy_from_slice(&b);
        }
        let pad = *out.last()? as usize;
        if pad == 0 || pad > 16 || pad > out.len() || !out[out.len() - pad..].iter().all(|&x| x as usize == pad) {
            return None;
        }
        out.truncate(out.len() - pad);
        Some(out)
    }
}

fn add(b: &mut [u8; 16], k: &[u8; 16]) {
    for i in 0..16 {
        b[i] ^= k[i];
    }
}

// state is column-major: b[c*4 + r]
fn shift_rows(b: &mut [u8; 16]) {
    let o = *b;
    for c in 0..4 {
        for r in 0..4 {
            b[c * 4 + r] = o[((c + r) % 4) * 4 + r];
        }
    }
}

fn inv_shift_rows(b: &mut [u8; 16]) {
    let o = *b;
    for c in 0..4 {
        for r in 0..4 {
            b[((c + r) % 4) * 4 + r] = o[c * 4 + r];
        }
    }
}

fn mix(b: &mut [u8; 16], m: [u8; 4]) {
    for c in 0..4 {
        let col = [b[c * 4], b[c * 4 + 1], b[c * 4 + 2], b[c * 4 + 3]];
        for r in 0..4 {
            b[c * 4 + r] = gm(col[0], m[(4 - r) % 4])
                ^ gm(col[1], m[(5 - r) % 4])
                ^ gm(col[2], m[(6 - r) % 4])
                ^ gm(col[3], m[(7 - r) % 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn fips197_c3_known_answer() {
        let key: Vec<u8> = (0u8..32).collect();
        let aes = Aes256::new(key.as_slice().try_into().unwrap());
        let pt = hex("00112233445566778899aabbccddeeff");
        let ct = hex("8ea2b7ca516745bfeafc49904b496089");
        let mut b: [u8; 16] = pt.as_slice().try_into().unwrap();
        aes.encrypt_block(&mut b);
        assert_eq!(b.to_vec(), ct);
        aes.decrypt_block(&mut b);
        assert_eq!(b.to_vec(), pt);
    }

    #[test]
    fn sbox_spot_values() {
        assert_eq!(SBOX[0], 0x63);
        assert_eq!(SBOX[1], 0x7c);
        assert_eq!(SBOX[0x53], 0xed);
        assert_eq!(INV_SBOX[0x63], 0);
    }

    #[test]
    fn pkcs7_roundtrip_and_bad_padding() {
        let aes = Aes256::new(&[7u8; 32]);
        let mut blk = *b"hello world\x05\x05\x05\x05\x05";
        aes.encrypt_block(&mut blk);
        assert_eq!(aes.decrypt_ecb_pkcs7(&blk).unwrap(), b"hello world");
        let mut bad = *b"hello world\x05\x05\x05\x05\x04";
        aes.encrypt_block(&mut bad);
        assert!(aes.decrypt_ecb_pkcs7(&bad).is_none());
        assert!(aes.decrypt_ecb_pkcs7(&blk[..15]).is_none());
    }
}
