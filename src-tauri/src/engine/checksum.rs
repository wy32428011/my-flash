//! 文件流式哈希校验（SHA-256 与纯 Rust RFC 1321 MD5）。

use std::io::{ErrorKind, Read};
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::error::{EngineError, Result};

const HASH_BUF_SIZE: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HashAlgo {
    Sha256,
    Md5,
}

impl HashAlgo {
    pub fn as_str(&self) -> &'static str {
        match self {
            HashAlgo::Sha256 => "sha256",
            HashAlgo::Md5 => "md5",
        }
    }
}

impl FromStr for HashAlgo {
    type Err = EngineError;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sha256" | "sha-256" => Ok(HashAlgo::Sha256),
            "md5" => Ok(HashAlgo::Md5),
            other => Err(EngineError::Other(format!("不支持的哈希算法: {other}"))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HashVerifyResult {
    pub algorithm: String,
    pub actual: String,
    pub expected: Option<String>,
    pub matched: Option<bool>,
}

/// 清理期望摘要中的空白、引号、可选 `sha256:`/`md5:` 前缀及大小写。
fn normalize_expected(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_matches(|c| c == '"' || c == '\'').trim();
    if let Some(rest) = strip_prefix_ci(s, "sha256:") {
        s = rest;
    } else if let Some(rest) = strip_prefix_ci(s, "sha-256:") {
        s = rest;
    } else if let Some(rest) = strip_prefix_ci(s, "md5:") {
        s = rest;
    }
    let s = s
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim()
        .to_ascii_lowercase();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// 流式计算文件摘要（`spawn_blocking` + 256KB 缓冲），返回小写 hex。
pub async fn compute_file_hash(path: &Path, algo: HashAlgo) -> Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || compute_file_hash_sync(&path, algo))
        .await
        .map_err(|e| EngineError::Other(format!("哈希计算任务异常: {e}")))?
}

fn compute_file_hash_sync(path: &Path, algo: HashAlgo) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; HASH_BUF_SIZE];
    match algo {
        HashAlgo::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(hex::encode(hasher.finalize()))
        }
        HashAlgo::Md5 => {
            let mut hasher = Md5::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => hasher.update(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(hex::encode(hasher.finalize()))
        }
    }
}

/// 计算并可选比对文件摘要。
pub async fn verify_file(
    path: &Path,
    algo: HashAlgo,
    expected: Option<&str>,
) -> Result<HashVerifyResult> {
    let actual = compute_file_hash(path, algo).await?;
    let expected = expected.and_then(normalize_expected);
    let matched = expected.as_deref().map(|e| e == actual);
    Ok(HashVerifyResult {
        algorithm: algo.as_str().to_string(),
        actual,
        expected,
        matched,
    })
}

/// RFC 1321 MD5（纯 Rust 自包含，避免新增 Cargo.lock 依赖）。
struct Md5 {
    state: [u32; 4],
    count_bytes: u64,
    buf: [u8; 64],
    buf_len: usize,
}

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, // round 1
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, // round 2
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, // round 3
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, // round 4
];

const MD5_K: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee, // 0..4
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501, // 4..8
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be, // 8..12
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821, // 12..16
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa, // 16..20
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8, // 20..24
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed, // 24..28
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a, // 28..32
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c, // 32..36
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70, // 36..40
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05, // 40..44
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665, // 44..48
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039, // 48..52
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1, // 52..56
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1, // 56..60
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391, // 60..64
];

impl Md5 {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            count_bytes: 0,
            buf: [0u8; 64],
            buf_len: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.count_bytes = self.count_bytes.wrapping_add(input.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = input.len().min(need);
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while input.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&input[..64]);
            self.compress(&block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buf[..input.len()].copy_from_slice(input);
            self.buf_len = input.len();
        }
    }

    fn finalize(mut self) -> [u8; 16] {
        let bit_len = self.count_bytes.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_len = if self.buf_len <= 56 {
            56 - self.buf_len
        } else {
            64 - self.buf_len + 56
        };
        const ZEROS: [u8; 64] = [0u8; 64];
        self.update(&ZEROS[..pad_len]);
        self.update(&bit_len.to_le_bytes());

        let mut out = [0u8; 16];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut m = [0u32; 16];
        for (i, slot) in m.iter_mut().enumerate() {
            let b = &block[i * 4..(i + 1) * 4];
            *slot = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];

        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | (!b & d), i)
            } else if i < 32 {
                ((d & b) | (!d & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | !d), (7 * i) % 16)
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(MD5_S[i]));
            a = temp;
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md5_hex(data: &[u8]) -> String {
        let mut h = Md5::new();
        h.update(data);
        hex::encode(h.finalize())
    }

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        assert_eq!(
            md5_hex(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
        assert_eq!(
            md5_hex(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[tokio::test]
    async fn verify_file_supports_sha256_md5_and_normalization() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.bin");
        std::fs::write(&file, b"abc").unwrap();

        let sha_res = verify_file(
            &file,
            HashAlgo::from_str("SHA256").unwrap(),
            Some("  \"SHA256:BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD\"  "),
        )
        .await
        .unwrap();
        assert_eq!(sha_res.algorithm, "sha256");
        assert_eq!(
            sha_res.actual,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha_res.matched, Some(true));

        let md5_res = verify_file(
            &file,
            HashAlgo::from_str("md5").unwrap(),
            Some("'md5:900150983CD24FB0D6963F7D28E17F72'"),
        )
        .await
        .unwrap();
        assert_eq!(md5_res.algorithm, "md5");
        assert_eq!(md5_res.actual, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_res.matched, Some(true));

        let no_exp = verify_file(&file, HashAlgo::Sha256, Some("   "))
            .await
            .unwrap();
        assert_eq!(no_exp.expected, None);
        assert_eq!(no_exp.matched, None);

        let mismatch = verify_file(&file, HashAlgo::Md5, Some("deadbeef"))
            .await
            .unwrap();
        assert_eq!(mismatch.matched, Some(false));

        let empty_file = dir.path().join("empty.bin");
        std::fs::write(&empty_file, b"").unwrap();
        assert_eq!(
            compute_file_hash(&empty_file, HashAlgo::Sha256)
                .await
                .unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            compute_file_hash(&empty_file, HashAlgo::Md5).await.unwrap(),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
    }

    #[test]
    fn hash_algo_rejects_unknown() {
        assert!(HashAlgo::from_str("sha1").is_err());
    }
}
