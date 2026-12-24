use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU32, Ordering};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub qop: Option<String>,
    pub algorithm: String,
}

pub struct DigestState {
    pub challenge: DigestChallenge,
    nonce_count: AtomicU32,
}

impl DigestState {
    pub fn new(challenge: DigestChallenge) -> Self {
        Self {
            challenge,
            nonce_count: AtomicU32::new(1),
        }
    }

    pub fn authorization(&self, username: &str, password: &str, method: &str, uri: &str) -> String {
        let ch = &self.challenge;
        let algo = ch.algorithm.to_ascii_uppercase();
        let use_sha256 = algo.starts_with("SHA-256") || algo.starts_with("SHA256");
        let use_sess = algo.ends_with("-SESS");

        let hash = |data: &str| -> String {
            if use_sha256 {
                hex::encode(Sha256::digest(data.as_bytes()))
            } else {
                md5_hex(data.as_bytes())
            }
        };

        let nc = self.nonce_count.fetch_add(1, Ordering::Relaxed);
        let nc_hex = format!("{nc:08x}");
        let cnonce = Uuid::new_v4().simple().to_string();

        let mut ha1 = hash(&format!("{username}:{}:{password}", ch.realm));
        if use_sess {
            ha1 = hash(&format!("{ha1}:{}:{cnonce}", ch.nonce));
        }
        let ha2 = hash(&format!("{method}:{uri}"));

        let has_auth_qop = ch
            .qop
            .as_deref()
            .is_some_and(|q| q.split(',').any(|t| t.trim().eq_ignore_ascii_case("auth")));

        let response = if has_auth_qop {
            hash(&format!("{ha1}:{}:{nc_hex}:{cnonce}:auth:{ha2}", ch.nonce))
        } else {
            hash(&format!("{ha1}:{}:{ha2}", ch.nonce))
        };

        let mut header = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\"",
            escape_quoted(username),
            escape_quoted(&ch.realm),
            escape_quoted(&ch.nonce),
            escape_quoted(uri),
            response
        );
        if !ch.algorithm.is_empty() {
            header.push_str(&format!(", algorithm={}", ch.algorithm));
        }
        if has_auth_qop {
            header.push_str(&format!(", qop=auth, nc={nc_hex}, cnonce=\"{cnonce}\""));
        }
        if let Some(opaque) = &ch.opaque {
            header.push_str(&format!(", opaque=\"{}\"", escape_quoted(opaque)));
        }
        header
    }
}

fn escape_quoted(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn parse_digest_challenge(header: &str) -> Option<DigestChallenge> {
    let trimmed = header.trim();
    let rest = if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("Digest ") {
        &trimmed[7..]
    } else {
        return None;
    };
    let mut realm = None;
    let mut nonce = None;
    let mut opaque = None;
    let mut qop = None;
    let mut algorithm = "MD5".to_owned();

    let mut i = 0;
    let bytes = rest.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            break;
        }
        let key = rest[k_start..i].trim().to_ascii_lowercase();
        i += 1;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            i += 1;
        }
        let val = if bytes.get(i) == Some(&b'"') {
            i += 1;
            let mut s = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    s.push(bytes[i + 1] as char);
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    s.push(bytes[i] as char);
                    i += 1;
                }
            }
            s
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            rest[v_start..i].trim().to_owned()
        };
        match key.as_str() {
            "realm" => realm = Some(val),
            "nonce" => nonce = Some(val),
            "opaque" => opaque = Some(val),
            "qop" => qop = Some(val),
            "algorithm" => algorithm = val,
            _ => {}
        }
    }

    Some(DigestChallenge {
        realm: realm?,
        nonce: nonce?,
        opaque,
        qop,
        algorithm,
    })
}

/// Minimal RFC 1321 MD5 implementation so HTTP Digest works with zero extra crates.
pub fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (
        0x6745_2301u32,
        0xefcd_ab89u32,
        0x98ba_dcfeu32,
        0x1032_5476u32,
    );

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            *word = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());
    hex::encode(digest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
    }

    #[test]
    fn parses_digest_challenge_and_builds_md5_and_sha256_headers() {
        let ch = parse_digest_challenge(
            r#"Digest realm="FlashNote", qop="auth, auth-int", nonce="n1", opaque="op1", algorithm=SHA-256"#,
        )
        .unwrap();
        assert_eq!(ch.realm, "FlashNote");
        assert_eq!(ch.nonce, "n1");
        assert_eq!(ch.opaque.as_deref(), Some("op1"));
        assert_eq!(ch.algorithm, "SHA-256");

        let state = DigestState::new(ch);
        let hdr = state.authorization("u", "p", "PROPFIND", "/dav/");
        assert!(hdr.starts_with("Digest username=\"u\""));
        assert!(hdr.contains("algorithm=SHA-256"));
        assert!(hdr.contains("qop=auth"));
        assert!(hdr.contains("nc=00000001"));
        assert!(hdr.contains("opaque=\"op1\""));

        let hdr2 = state.authorization("u", "p", "GET", "/dav/a.md");
        assert!(hdr2.contains("nc=00000002"));
    }
}
