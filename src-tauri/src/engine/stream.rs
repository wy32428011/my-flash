//! 原生 HLS (`.m3u8`) 与 DASH (`.mpd`) 流媒体解析、并发分片下载、AES-128 解密与合并。
//! 本模块不依赖 `tauri`。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::download;
use super::error::{EngineError, Result};
use super::filename;
use super::limiter::Limiter;
use super::probe::{self, HttpHeaders};

const MAX_CONNECTIONS: usize = 64;
const MAX_RETRIES: u32 = 6;
const STALL_TIMEOUT: Duration = Duration::from_secs(20);
const SPEED_WINDOW: Duration = Duration::from_secs(4);
const MAX_DASH_SEGMENTS: u64 = 50_000;
const DASH_REP_FRAGMENT_PREFIX: &str = "mf_rep=";
const COPY_BUF_SIZE: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamVariant {
    pub id: String,
    pub label: String,
    pub url: String,
    pub audio_url: Option<String>,
    pub bandwidth: Option<u64>,
    pub resolution: Option<String>,
    pub codecs: Option<String>,
    pub encrypted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInfo {
    pub url: String,
    /// `"hls"` | `"dash"`
    pub stream_type: String,
    pub title: String,
    pub variants: Vec<StreamVariant>,
}

#[derive(Debug, Clone)]
pub struct StreamSpec {
    pub url: String,
    pub variant_url: String,
    pub audio_url: Option<String>,
    pub stream_type: String,
    pub dest: PathBuf,
    pub connections: usize,
    pub headers: HttpHeaders,
    pub ffmpeg_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct HlsKeySpec {
    uri: String,
    iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone)]
struct SegItem {
    url: String,
    byte_range: Option<(u64, u64)>,
    key: Option<HlsKeySpec>,
    media_sequence: u128,
}

// ---- 纯 Rust FIPS 197 AES-128-CBC + PKCS#7 ----

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        table[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    table
};

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

fn xtime(b: u8) -> u8 {
    (b << 1) ^ (((b >> 7) & 1) * 0x1b)
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn aes128_expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut w = [0u8; 176];
    w[..16].copy_from_slice(key);
    for i in 4..44 {
        let mut t = [
            w[(i - 1) * 4],
            w[(i - 1) * 4 + 1],
            w[(i - 1) * 4 + 2],
            w[(i - 1) * 4 + 3],
        ];
        if i % 4 == 0 {
            t = [
                SBOX[t[1] as usize] ^ RCON[(i / 4) - 1],
                SBOX[t[2] as usize],
                SBOX[t[3] as usize],
                SBOX[t[0] as usize],
            ];
        }
        for j in 0..4 {
            w[i * 4 + j] = w[(i - 4) * 4 + j] ^ t[j];
        }
    }
    let mut round_keys = [[0u8; 16]; 11];
    for (r, rk) in round_keys.iter_mut().enumerate() {
        rk.copy_from_slice(&w[r * 16..(r + 1) * 16]);
    }
    round_keys
}

fn add_round_key(state: &mut [u8; 16], rk: &[u8; 16]) {
    for (s, k) in state.iter_mut().zip(rk.iter()) {
        *s ^= *k;
    }
}

fn inv_shift_rows(s: &mut [u8; 16]) {
    // 列主序状态矩阵：索引 = col * 4 + row
    // 第 1 行右移 1
    let t = s[13];
    s[13] = s[9];
    s[9] = s[5];
    s[5] = s[1];
    s[1] = t;
    // 第 2 行右移 2
    s.swap(2, 10);
    s.swap(6, 14);
    // 第 3 行右移 3（左移 1）
    let t = s[3];
    s[3] = s[7];
    s[7] = s[11];
    s[11] = s[15];
    s[15] = t;
}

fn inv_sub_bytes(s: &mut [u8; 16]) {
    for b in s.iter_mut() {
        *b = INV_SBOX[*b as usize];
    }
}

fn inv_mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = c * 4;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        s[i] = gf_mul(a0, 0x0e) ^ gf_mul(a1, 0x0b) ^ gf_mul(a2, 0x0d) ^ gf_mul(a3, 0x09);
        s[i + 1] = gf_mul(a0, 0x09) ^ gf_mul(a1, 0x0e) ^ gf_mul(a2, 0x0b) ^ gf_mul(a3, 0x0d);
        s[i + 2] = gf_mul(a0, 0x0d) ^ gf_mul(a1, 0x09) ^ gf_mul(a2, 0x0e) ^ gf_mul(a3, 0x0b);
        s[i + 3] = gf_mul(a0, 0x0b) ^ gf_mul(a1, 0x0d) ^ gf_mul(a2, 0x09) ^ gf_mul(a3, 0x0e);
    }
}

fn aes128_decrypt_block(round_keys: &[[u8; 16]; 11], input: &[u8; 16]) -> [u8; 16] {
    let mut state = *input;
    add_round_key(&mut state, &round_keys[10]);
    for r in (1..10).rev() {
        inv_shift_rows(&mut state);
        inv_sub_bytes(&mut state);
        add_round_key(&mut state, &round_keys[r]);
        inv_mix_columns(&mut state);
    }
    inv_shift_rows(&mut state);
    inv_sub_bytes(&mut state);
    add_round_key(&mut state, &round_keys[0]);
    state
}

fn pkcs7_unpad(buf: &mut Vec<u8>) -> Result<()> {
    let Some(&last) = buf.last() else {
        return Err(EngineError::Other("PKCS#7 填充校验失败：空数据".into()));
    };
    let pad = last as usize;
    if pad == 0 || pad > 16 || pad > buf.len() {
        return Err(EngineError::Other(
            "PKCS#7 填充校验失败：填充长度非法".into(),
        ));
    }
    let tail = &buf[buf.len() - pad..];
    if !tail.iter().all(|&b| b == last) {
        return Err(EngineError::Other(
            "PKCS#7 填充校验失败：填充字节不一致".into(),
        ));
    }
    buf.truncate(buf.len() - pad);
    Ok(())
}

fn aes128_cbc_decrypt_pkcs7(key: &[u8; 16], iv: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(EngineError::Other("AES-128 密文长度不是 16 的倍数".into()));
    }
    let round_keys = aes128_expand_key(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev = *iv;
    for chunk in ciphertext.as_chunks::<16>().0 {
        let block = *chunk;
        let mut plain = aes128_decrypt_block(&round_keys, &block);
        for (p, v) in plain.iter_mut().zip(prev.iter()) {
            *p ^= *v;
        }
        out.extend_from_slice(&plain);
        prev = block;
    }
    pkcs7_unpad(&mut out)?;
    Ok(out)
}

// ---- 公共辅助 ----

pub fn temp_dir(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".stream_tmp");
    PathBuf::from(s)
}

pub fn cleanup_temp(dest: &Path) {
    let dir = temp_dir(dest);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn strip_rep_fragment(raw: &str) -> (String, Option<String>) {
    let Ok(mut parsed) = Url::parse(raw) else {
        return (raw.to_string(), None);
    };
    let rep_id = parsed
        .fragment()
        .and_then(|f| f.strip_prefix(DASH_REP_FRAGMENT_PREFIX))
        .map(|encoded| {
            percent_encoding::percent_decode_str(encoded)
                .decode_utf8_lossy()
                .into_owned()
        });
    if rep_id.is_some() {
        parsed.set_fragment(None);
    }
    (parsed.to_string(), rep_id)
}

fn with_rep_fragment(base_url: &Url, rep_id: &str) -> String {
    let mut u = base_url.clone();
    let encoded = percent_encoding::utf8_percent_encode(rep_id, percent_encoding::NON_ALPHANUMERIC);
    u.set_fragment(Some(&format!("{DASH_REP_FRAGMENT_PREFIX}{encoded}")));
    u.to_string()
}

fn title_from_url(url: &Url) -> String {
    let raw = filename::from_url(url).unwrap_or_else(|| "stream".to_string());
    let sanitized = filename::sanitize(&raw);
    let lower = sanitized.to_ascii_lowercase();
    for ext in [".m3u8", ".m3u", ".mpd"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            if !stem.is_empty() {
                return sanitized[..stem.len()].to_string();
            }
        }
    }
    if sanitized.is_empty() {
        "stream".to_string()
    } else {
        sanitized
    }
}

fn resolve_http_url(base: &Url, relative: &str) -> Result<Url> {
    let joined = base
        .join(relative.trim())
        .map_err(|_| EngineError::InvalidUrl(relative.to_string()))?;
    match joined.scheme() {
        "http" | "https" => Ok(joined),
        _ => Err(EngineError::InvalidUrl(joined.to_string())),
    }
}

fn parse_attr_list(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        let key = input[k_start..i].trim().to_ascii_uppercase();
        i += 1; // 跳过 '='
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let s = input[v_start..i].to_string();
            if i < bytes.len() {
                i += 1;
            }
            s
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            input[v_start..i].trim().to_string()
        };
        if !key.is_empty() {
            out.push((key, val));
        }
    }
    out
}

fn attr_get<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn parse_hex_iv(raw: &str) -> Result<[u8; 16]> {
    let stripped = raw
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim());
    if stripped.is_empty()
        || stripped.len() > 32
        || !stripped.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(EngineError::Other(format!("无效的 HLS AES-128 IV: {raw}")));
    }
    let padded = format!("{stripped:0>32}");
    let bytes = hex::decode(&padded)
        .map_err(|e| EngineError::Other(format!("解析 HLS AES-128 IV 失败: {e}")))?;
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&bytes);
    Ok(iv)
}

fn parse_hls_byterange(spec: &str, prev_end: Option<u64>) -> Result<(u64, u64)> {
    let trimmed = spec.trim();
    let (len_s, offset_opt) = match trimmed.split_once('@') {
        Some((l, o)) => (l, Some(o)),
        None => (trimmed, None),
    };
    let len: u64 = len_s
        .trim()
        .parse()
        .map_err(|_| EngineError::Other(format!("无效的 BYTERANGE 长度: {spec}")))?;
    if len == 0 {
        return Err(EngineError::Other("BYTERANGE 长度不能为 0".into()));
    }
    let start = match offset_opt {
        Some(o) => o
            .trim()
            .parse()
            .map_err(|_| EngineError::Other(format!("无效的 BYTERANGE 偏移: {spec}")))?,
        None => prev_end.ok_or_else(|| EngineError::Other("BYTERANGE 缺少起始偏移".into()))?,
    };
    let end = start
        .checked_add(len - 1)
        .ok_or_else(|| EngineError::Other("BYTERANGE 溢出".into()))?;
    Ok((start, end))
}

fn format_bandwidth(bw: u64) -> String {
    if bw >= 1_000_000 {
        format!("{:.1} Mbps", bw as f64 / 1_000_000.0)
    } else if bw >= 1_000 {
        format!("{} kbps", bw / 1_000)
    } else {
        format!("{bw} bps")
    }
}

fn detect_stream_type(url: &Url, body: &str) -> Option<&'static str> {
    let path_lower = url.path().to_ascii_lowercase();
    if path_lower.ends_with(".mpd") {
        return Some("dash");
    }
    if path_lower.ends_with(".m3u8") || path_lower.ends_with(".m3u") {
        return Some("hls");
    }
    let trimmed = body.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with("#EXTM3U") || trimmed.contains("#EXTM3U") {
        return Some("hls");
    }
    if trimmed.contains("<MPD") {
        return Some("dash");
    }
    None
}

async fn fetch_text(
    client: &Client,
    target: &Url,
    origin: &Url,
    headers: &HttpHeaders,
) -> Result<(Url, String)> {
    let out =
        probe::send_with_safe_redirects(client, Method::GET, target, origin, headers, None).await?;
    let status = out.resp.status();
    let code = status.as_u16();
    if code == 429 || code == 503 {
        return Err(EngineError::RateLimited {
            retry_after_secs: probe::parse_retry_after(out.resp.headers()),
        });
    }
    if !status.is_success() {
        return Err(EngineError::Status(code));
    }
    let final_url = out.resp.url().clone();
    let bytes = out.resp.bytes().await?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok((final_url, text))
}

// ---- HLS 解析 ----

fn parse_hls_key_tag(val: &str, base_url: &Url) -> Result<(Option<HlsKeySpec>, bool)> {
    let attrs = parse_attr_list(val);
    let method = attr_get(&attrs, "METHOD")
        .unwrap_or("NONE")
        .to_ascii_uppercase();
    match method.as_str() {
        "NONE" => Ok((None, false)),
        "AES-128" => {
            let uri_raw = attr_get(&attrs, "URI")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| EngineError::Other("HLS AES-128 密钥缺少 URI".into()))?;
            let uri = resolve_http_url(base_url, uri_raw)?.to_string();
            let iv = match attr_get(&attrs, "IV") {
                Some(raw) if !raw.trim().is_empty() => Some(parse_hex_iv(raw)?),
                _ => None,
            };
            Ok((Some(HlsKeySpec { uri, iv }), true))
        }
        other => Err(EngineError::Other(format!(
            "暂不支持的 HLS 加密方法: {other}（DRM 流暂不支持）"
        ))),
    }
}

fn parse_hls_master(base_url: &Url, content: &str) -> Result<Vec<StreamVariant>> {
    let mut audio_groups: HashMap<String, (String, bool)> = HashMap::new();
    let mut session_encrypted = false;

    let lines: Vec<&str> = content
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .collect();

    for line in &lines {
        if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
            let (_, enc) = parse_hls_key_tag(rest, base_url)?;
            if enc {
                session_encrypted = true;
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let attrs = parse_attr_list(rest);
            let media_type = attr_get(&attrs, "TYPE").unwrap_or("");
            if !media_type.eq_ignore_ascii_case("AUDIO") {
                continue;
            }
            let (Some(group_id), Some(uri_raw)) =
                (attr_get(&attrs, "GROUP-ID"), attr_get(&attrs, "URI"))
            else {
                continue;
            };
            let is_default =
                attr_get(&attrs, "DEFAULT").is_some_and(|v| v.eq_ignore_ascii_case("YES"));
            if let Ok(resolved) = resolve_http_url(base_url, uri_raw) {
                let entry = audio_groups.get(group_id);
                if entry.is_none() || (is_default && entry.is_some_and(|(_, d)| !*d)) {
                    audio_groups.insert(group_id.to_string(), (resolved.to_string(), is_default));
                }
            }
        }
    }

    let mut variants = Vec::new();
    let mut pending_attrs: Option<Vec<(String, String)>> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending_attrs = Some(parse_attr_list(rest));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(attrs) = pending_attrs.take() {
            let resolved = resolve_http_url(base_url, line)?;
            let bandwidth = attr_get(&attrs, "BANDWIDTH")
                .or_else(|| attr_get(&attrs, "AVERAGE-BANDWIDTH"))
                .and_then(|v| v.parse::<u64>().ok());
            let resolution = attr_get(&attrs, "RESOLUTION")
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let codecs = attr_get(&attrs, "CODECS")
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let audio_url = attr_get(&attrs, "AUDIO")
                .and_then(|g| audio_groups.get(g))
                .map(|(u, _)| u.clone());

            let label = match (&resolution, bandwidth) {
                (Some(res), Some(bw)) => format!("{res} · {}", format_bandwidth(bw)),
                (Some(res), None) => res.clone(),
                (None, Some(bw)) => format_bandwidth(bw),
                (None, None) => format!("清晰度 {}", variants.len() + 1),
            };
            variants.push(StreamVariant {
                id: variants.len().to_string(),
                label,
                url: resolved.to_string(),
                audio_url,
                bandwidth,
                resolution,
                codecs,
                encrypted: session_encrypted,
            });
        }
    }

    variants.sort_by_key(|a| std::cmp::Reverse(a.bandwidth.unwrap_or(0)));
    for (idx, v) in variants.iter_mut().enumerate() {
        v.id = idx.to_string();
    }
    Ok(variants)
}

fn parse_hls_media(base_url: &Url, content: &str) -> Result<(Vec<SegItem>, bool)> {
    let mut media_sequence: u128 = 0;
    let mut current_key: Option<HlsKeySpec> = None;
    let mut any_encrypted = false;
    let mut pending_byterange: Option<(u64, u64)> = None;
    let mut last_byterange_end: HashMap<String, u64> = HashMap::new();
    let mut segments = Vec::new();

    for raw_line in content.trim_start_matches('\u{feff}').lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_sequence = rest
                .trim()
                .parse()
                .map_err(|_| EngineError::Other("无效的 EXT-X-MEDIA-SEQUENCE".into()))?;
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let (key, enc) = parse_hls_key_tag(rest, base_url)?;
            current_key = key;
            if enc {
                any_encrypted = true;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = parse_attr_list(rest);
            let uri_raw = attr_get(&attrs, "URI")
                .filter(|s| !s.is_empty())
                .ok_or_else(|| EngineError::Other("EXT-X-MAP 缺少 URI".into()))?;
            let map_url = resolve_http_url(base_url, uri_raw)?;
            let byte_range = match attr_get(&attrs, "BYTERANGE") {
                Some(spec) => {
                    let br = parse_hls_byterange(spec, None)?;
                    Some(br)
                }
                None => None,
            };
            segments.push(SegItem {
                url: map_url.to_string(),
                byte_range,
                key: current_key.clone(),
                media_sequence,
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let prev = last_byterange_end.get("__last__").copied();
            let br = parse_hls_byterange(rest, prev)?;
            last_byterange_end.insert("__last__".to_string(), br.1 + 1);
            pending_byterange = Some(br);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let seg_url = resolve_http_url(base_url, line)?;
        segments.push(SegItem {
            url: seg_url.to_string(),
            byte_range: pending_byterange.take(),
            key: current_key.clone(),
            media_sequence,
        });
        media_sequence = media_sequence.saturating_add(1);
    }

    if segments.is_empty() {
        return Err(EngineError::Other("HLS 播放列表中没有可下载的分片".into()));
    }
    Ok((segments, any_encrypted))
}

// ---- DASH `.mpd` 解析 ----

#[derive(Debug, Clone, Default)]
struct DashTimelineEntry {
    t: Option<u64>,
    d: u64,
    r: i64,
}

#[derive(Debug, Clone, Default)]
struct DashSegTemplate {
    initialization: Option<String>,
    media: Option<String>,
    start_number: Option<u64>,
    timescale: Option<u64>,
    duration: Option<u64>,
    timeline: Option<Vec<DashTimelineEntry>>,
}

impl DashSegTemplate {
    fn merged_over(&self, parent: Option<&Self>) -> Self {
        let Some(p) = parent else {
            return self.clone();
        };
        Self {
            initialization: self
                .initialization
                .clone()
                .or_else(|| p.initialization.clone()),
            media: self.media.clone().or_else(|| p.media.clone()),
            start_number: self.start_number.or(p.start_number),
            timescale: self.timescale.or(p.timescale),
            duration: self.duration.or(p.duration),
            timeline: self.timeline.clone().or_else(|| p.timeline.clone()),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct DashSegList {
    initialization: Option<(String, Option<(u64, u64)>)>,
    segments: Vec<(String, Option<(u64, u64)>)>,
}

#[derive(Debug, Clone)]
struct DashRep {
    id: String,
    kind: DashTrackKind,
    bandwidth: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
    codecs: Option<String>,
    base_url: Url,
    template: Option<DashSegTemplate>,
    seg_list: Option<DashSegList>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DashTrackKind {
    Video,
    Audio,
    Other,
}

fn parse_iso_duration(s: &str) -> Option<f64> {
    let s = s.trim();
    let rest = s.strip_prefix("PT").or_else(|| s.strip_prefix("P"))?;
    let mut total = 0.0f64;
    let mut num = String::new();
    let mut in_time = s.starts_with("PT");
    for ch in rest.chars() {
        if ch == 'T' {
            in_time = true;
            num.clear();
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
            continue;
        }
        let v: f64 = num.parse().ok()?;
        num.clear();
        match (in_time, ch) {
            (false, 'D') => total += v * 86_400.0,
            (true, 'H') => total += v * 3_600.0,
            (true, 'M') => total += v * 60.0,
            (true, 'S') => total += v,
            _ => {}
        }
    }
    (total > 0.0).then_some(total)
}

fn parse_dash_byte_range(raw: &str) -> Option<(u64, u64)> {
    let (a, b) = raw.trim().split_once('-')?;
    let start: u64 = a.trim().parse().ok()?;
    let end: u64 = b.trim().parse().ok()?;
    (end >= start).then_some((start, end))
}

fn classify_dash_track(
    content_type: Option<&str>,
    mime_type: Option<&str>,
    codecs: Option<&str>,
) -> DashTrackKind {
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("video") {
            return DashTrackKind::Video;
        }
        if lower.contains("audio") {
            return DashTrackKind::Audio;
        }
    }
    if let Some(mt) = mime_type {
        let lower = mt.to_ascii_lowercase();
        if lower.starts_with("video/") {
            return DashTrackKind::Video;
        }
        if lower.starts_with("audio/") {
            return DashTrackKind::Audio;
        }
    }
    if let Some(c) = codecs {
        let lower = c.to_ascii_lowercase();
        if ["avc", "hev", "hvc", "vp0", "vp8", "vp9", "av01"]
            .iter()
            .any(|p| lower.contains(p))
        {
            return DashTrackKind::Video;
        }
        if ["mp4a", "opus", "ec-3", "ac-3", "vorbis", "flac"]
            .iter()
            .any(|p| lower.contains(p))
        {
            return DashTrackKind::Audio;
        }
    }
    DashTrackKind::Other
}

fn expand_dash_template(
    pattern: &str,
    rep_id: &str,
    bandwidth: u64,
    number: u64,
    time: u64,
) -> String {
    let mut out = String::with_capacity(pattern.len() + 16);
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if i + 1 < chars.len() && chars[i + 1] == '$' {
            out.push('$');
            i += 2;
            continue;
        }
        let mut j = i + 1;
        while j < chars.len() && chars[j] != '$' {
            j += 1;
        }
        if j >= chars.len() {
            out.push('$');
            i += 1;
            continue;
        }
        let token: String = chars[i + 1..j].iter().collect();
        if token == "RepresentationID" {
            out.push_str(rep_id);
        } else if let Some(val) = eval_dash_numeric_token(&token, "Number", number)
            .or_else(|| eval_dash_numeric_token(&token, "Time", time))
            .or_else(|| eval_dash_numeric_token(&token, "Bandwidth", bandwidth))
        {
            out.push_str(&val);
        } else {
            out.push('$');
            out.push_str(&token);
            out.push('$');
        }
        i = j + 1;
    }
    out
}

fn eval_dash_numeric_token(token: &str, name: &str, value: u64) -> Option<String> {
    if token == name {
        return Some(value.to_string());
    }
    let fmt = token.strip_prefix(name)?.strip_prefix('%')?;
    let digits = fmt.strip_suffix('d')?;
    let width: usize = digits.strip_prefix('0').unwrap_or(digits).parse().ok()?;
    Some(format!("{value:0width$}"))
}

fn xml_attr(e: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == name {
            return attr
                .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .ok()
                .map(|c| c.into_owned());
        }
    }
    None
}

fn parse_dash_mpd(base_url: &Url, xml: &str) -> Result<(Option<f64>, Vec<DashRep>)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut mpd_duration: Option<f64> = None;
    let mut mpd_base = base_url.clone();
    let mut period_base: Option<Url> = None;
    let mut adapt_base: Option<Url> = None;
    let mut rep_base: Option<Url> = None;

    let mut in_first_period = false;
    let mut period_seen = false;
    let mut in_base_url = false;
    let mut base_url_buf = String::new();
    let mut base_url_depth = 0usize;

    let mut depth = 0usize;
    let mut adapt_depth: Option<usize> = None;
    let mut rep_depth: Option<usize> = None;
    let mut adapt_ct: Option<String> = None;
    let mut adapt_mt: Option<String> = None;
    let mut adapt_codecs: Option<String> = None;
    let mut adapt_w: Option<u32> = None;
    let mut adapt_h: Option<u32> = None;
    let mut adapt_tpl: Option<DashSegTemplate> = None;

    let mut cur_rep: Option<DashRep> = None;
    let mut cur_tpl: Option<DashSegTemplate> = None;
    let mut cur_tpl_owner: Option<&'static str> = None;
    let mut cur_timeline: Option<Vec<DashTimelineEntry>> = None;
    let mut cur_seg_list: Option<DashSegList> = None;
    let mut reps = Vec::new();

    let check_drm = |e: &quick_xml::events::BytesStart<'_>| -> Result<()> {
        let value = xml_attr(e, "value").unwrap_or_default();
        let lower = value.trim().to_ascii_lowercase();
        if lower == "clear" || lower == "none" {
            return Ok(());
        }
        Err(EngineError::Other("暂不支持受 DRM 保护的 DASH 流".into()))
    };

    let apply_seg_template_attrs =
        |tpl: &mut DashSegTemplate, e: &quick_xml::events::BytesStart<'_>| {
            if let Some(v) = xml_attr(e, "initialization") {
                tpl.initialization = Some(v);
            }
            if let Some(v) = xml_attr(e, "media") {
                tpl.media = Some(v);
            }
            if let Some(v) = xml_attr(e, "startNumber").and_then(|s| s.parse().ok()) {
                tpl.start_number = Some(v);
            }
            if let Some(v) = xml_attr(e, "timescale").and_then(|s| s.parse().ok()) {
                tpl.timescale = Some(v);
            }
            if let Some(v) = xml_attr(e, "duration").and_then(|s| s.parse().ok()) {
                tpl.duration = Some(v);
            }
        };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                let tag = e.local_name();
                match tag.as_ref() {
                    "MPD" => {
                        mpd_duration = xml_attr(&e, "mediaPresentationDuration")
                            .as_deref()
                            .and_then(parse_iso_duration);
                    }
                    "Period" => {
                        if !period_seen {
                            period_seen = true;
                            in_first_period = true;
                            period_base = Some(mpd_base.clone());
                        } else {
                            in_first_period = false;
                        }
                    }
                    "ContentProtection" => {
                        if in_first_period || !period_seen {
                            check_drm(&e)?;
                        }
                    }
                    "BaseURL" => {
                        in_base_url = true;
                        base_url_buf.clear();
                        base_url_depth = depth;
                    }
                    "AdaptationSet" if in_first_period => {
                        adapt_depth = Some(depth);
                        adapt_base = period_base.clone().or_else(|| Some(mpd_base.clone()));
                        adapt_ct = xml_attr(&e, "contentType");
                        adapt_mt = xml_attr(&e, "mimeType");
                        adapt_codecs = xml_attr(&e, "codecs");
                        adapt_w = xml_attr(&e, "width").and_then(|s| s.parse().ok());
                        adapt_h = xml_attr(&e, "height").and_then(|s| s.parse().ok());
                        adapt_tpl = None;
                    }
                    "Representation" if in_first_period => {
                        rep_depth = Some(depth);
                        let parent_base = adapt_base
                            .clone()
                            .or_else(|| period_base.clone())
                            .unwrap_or_else(|| mpd_base.clone());
                        rep_base = Some(parent_base.clone());
                        let id = xml_attr(&e, "id").unwrap_or_else(|| reps.len().to_string());
                        let bandwidth = xml_attr(&e, "bandwidth").and_then(|s| s.parse().ok());
                        let width = xml_attr(&e, "width")
                            .and_then(|s| s.parse().ok())
                            .or(adapt_w);
                        let height = xml_attr(&e, "height")
                            .and_then(|s| s.parse().ok())
                            .or(adapt_h);
                        let codecs = xml_attr(&e, "codecs").or_else(|| adapt_codecs.clone());
                        let mt = xml_attr(&e, "mimeType").or_else(|| adapt_mt.clone());
                        let kind = classify_dash_track(
                            adapt_ct.as_deref(),
                            mt.as_deref(),
                            codecs.as_deref(),
                        );
                        cur_rep = Some(DashRep {
                            id,
                            kind,
                            bandwidth,
                            width,
                            height,
                            codecs,
                            base_url: parent_base,
                            template: None,
                            seg_list: None,
                        });
                    }
                    "SegmentTemplate" if in_first_period => {
                        let mut tpl = DashSegTemplate::default();
                        apply_seg_template_attrs(&mut tpl, &e);
                        cur_tpl_owner = if rep_depth.is_some() {
                            Some("rep")
                        } else {
                            Some("adapt")
                        };
                        cur_tpl = Some(tpl);
                    }
                    "SegmentTimeline" if cur_tpl.is_some() => {
                        cur_timeline = Some(Vec::new());
                    }
                    "SegmentList" if in_first_period && cur_rep.is_some() => {
                        cur_seg_list = Some(DashSegList::default());
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let tag = e.local_name();
                match tag.as_ref() {
                    "ContentProtection" => {
                        if in_first_period || !period_seen {
                            check_drm(&e)?;
                        }
                    }
                    "Representation" if in_first_period => {
                        let parent_base = adapt_base
                            .clone()
                            .or_else(|| period_base.clone())
                            .unwrap_or_else(|| mpd_base.clone());
                        let id = xml_attr(&e, "id").unwrap_or_else(|| reps.len().to_string());
                        let bandwidth = xml_attr(&e, "bandwidth").and_then(|s| s.parse().ok());
                        let width = xml_attr(&e, "width")
                            .and_then(|s| s.parse().ok())
                            .or(adapt_w);
                        let height = xml_attr(&e, "height")
                            .and_then(|s| s.parse().ok())
                            .or(adapt_h);
                        let codecs = xml_attr(&e, "codecs").or_else(|| adapt_codecs.clone());
                        let mt = xml_attr(&e, "mimeType").or_else(|| adapt_mt.clone());
                        let kind = classify_dash_track(
                            adapt_ct.as_deref(),
                            mt.as_deref(),
                            codecs.as_deref(),
                        );
                        reps.push(DashRep {
                            id,
                            kind,
                            bandwidth,
                            width,
                            height,
                            codecs,
                            base_url: parent_base,
                            template: adapt_tpl.clone(),
                            seg_list: None,
                        });
                    }
                    "SegmentTemplate" if in_first_period => {
                        let mut tpl = DashSegTemplate::default();
                        apply_seg_template_attrs(&mut tpl, &e);
                        if let Some(ref mut rep) = cur_rep {
                            rep.template = Some(tpl.merged_over(adapt_tpl.as_ref()));
                        } else if adapt_depth.is_some() {
                            adapt_tpl = Some(tpl);
                        }
                    }
                    "S" => {
                        if let Some(ref mut tl) = cur_timeline {
                            if let Some(d) = xml_attr(&e, "d").and_then(|s| s.parse::<u64>().ok()) {
                                let t = xml_attr(&e, "t").and_then(|s| s.parse::<u64>().ok());
                                let r = xml_attr(&e, "r")
                                    .and_then(|s| s.parse::<i64>().ok())
                                    .unwrap_or(0);
                                tl.push(DashTimelineEntry { t, d, r });
                            }
                        }
                    }
                    "Initialization" => {
                        if let Some(ref mut sl) = cur_seg_list {
                            if let Some(src) = xml_attr(&e, "sourceURL") {
                                let range = xml_attr(&e, "range")
                                    .as_deref()
                                    .and_then(parse_dash_byte_range);
                                sl.initialization = Some((src, range));
                            }
                        }
                    }
                    "SegmentURL" => {
                        if let Some(ref mut sl) = cur_seg_list {
                            if let Some(media) = xml_attr(&e, "media") {
                                let range = xml_attr(&e, "mediaRange")
                                    .as_deref()
                                    .and_then(parse_dash_byte_range);
                                sl.segments.push((media, range));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) if in_base_url => {
                base_url_buf.push_str(t.xml10_content().as_ref());
            }
            Ok(Event::CData(c)) if in_base_url => {
                base_url_buf.push_str(c.xml10_content().as_ref());
            }
            Ok(Event::GeneralRef(r)) if in_base_url => {
                if let Ok(Some(ch)) = r.resolve_char_ref() {
                    base_url_buf.push(ch);
                } else {
                    let name = r.xml10_content();
                    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(name.as_ref()) {
                        base_url_buf.push_str(resolved);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let tag = e.local_name();
                match tag.as_ref() {
                    "BaseURL" if in_base_url && depth == base_url_depth => {
                        in_base_url = false;
                        let val = base_url_buf.trim();
                        if !val.is_empty() {
                            if rep_depth.is_some() {
                                let parent = adapt_base
                                    .as_ref()
                                    .or(period_base.as_ref())
                                    .unwrap_or(&mpd_base);
                                let resolved = resolve_http_url(parent, val)?;
                                rep_base = Some(resolved.clone());
                                if let Some(ref mut rep) = cur_rep {
                                    rep.base_url = resolved;
                                }
                            } else if adapt_depth.is_some() {
                                let parent = period_base.as_ref().unwrap_or(&mpd_base);
                                adapt_base = Some(resolve_http_url(parent, val)?);
                            } else if in_first_period {
                                period_base = Some(resolve_http_url(&mpd_base, val)?);
                            } else if !period_seen {
                                mpd_base = resolve_http_url(&mpd_base, val)?;
                            }
                        }
                    }
                    "SegmentTimeline" => {
                        if let (Some(ref mut tpl), Some(tl)) = (&mut cur_tpl, cur_timeline.take()) {
                            tpl.timeline = Some(tl);
                        }
                    }
                    "SegmentTemplate" => {
                        if let Some(tpl) = cur_tpl.take() {
                            match cur_tpl_owner.take() {
                                Some("rep") => {
                                    if let Some(ref mut rep) = cur_rep {
                                        rep.template = Some(tpl.merged_over(adapt_tpl.as_ref()));
                                    }
                                }
                                Some("adapt") => {
                                    adapt_tpl = Some(tpl);
                                }
                                _ => {}
                            }
                        }
                    }
                    "SegmentList" => {
                        if let (Some(ref mut rep), Some(sl)) = (&mut cur_rep, cur_seg_list.take()) {
                            rep.seg_list = Some(sl);
                        }
                    }
                    "Representation" if rep_depth == Some(depth) => {
                        rep_depth = None;
                        rep_base = None;
                        if let Some(mut rep) = cur_rep.take() {
                            if rep.template.is_none() {
                                rep.template = adapt_tpl.clone();
                            }
                            reps.push(rep);
                        }
                    }
                    "AdaptationSet" if adapt_depth == Some(depth) => {
                        adapt_depth = None;
                        adapt_base = None;
                        adapt_ct = None;
                        adapt_mt = None;
                        adapt_codecs = None;
                        adapt_w = None;
                        adapt_h = None;
                        adapt_tpl = None;
                    }
                    "Period" => {
                        in_first_period = false;
                        period_base = None;
                    }
                    _ => {}
                }
                let _ = &rep_base;
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(EngineError::Other(format!("解析 DASH MPD XML 失败: {e}")));
            }
            _ => {}
        }
    }

    if reps.is_empty() {
        return Err(EngineError::Other("DASH MPD 中未找到可用流轨道".into()));
    }
    Ok((mpd_duration, reps))
}

fn build_dash_segments(rep: &DashRep, mpd_duration: Option<f64>) -> Result<Vec<SegItem>> {
    let mut items = Vec::new();
    let bw = rep.bandwidth.unwrap_or(0);

    if let Some(ref tpl) = rep.template {
        let start_num = tpl.start_number.unwrap_or(1);
        let timescale = tpl.timescale.unwrap_or(1).max(1);
        if let Some(ref init_pat) = tpl.initialization {
            let expanded = expand_dash_template(init_pat, &rep.id, bw, start_num, 0);
            let url = resolve_http_url(&rep.base_url, &expanded)?;
            items.push(SegItem {
                url: url.to_string(),
                byte_range: None,
                key: None,
                media_sequence: 0,
            });
        }
        let media_pat = tpl
            .media
            .as_deref()
            .ok_or_else(|| EngineError::Other("DASH SegmentTemplate 缺少 media 模板".into()))?;
        if let Some(ref timeline) = tpl.timeline {
            let mut cur_num = start_num;
            let mut cur_time = 0u64;
            let mut emitted = 0u64;
            for entry in timeline {
                if let Some(t) = entry.t {
                    cur_time = t;
                }
                let repeats: u64 = if entry.r < 0 {
                    match mpd_duration {
                        Some(dur_s) if entry.d > 0 => {
                            let total_ticks = (dur_s * timescale as f64) as u64;
                            let rem = total_ticks.saturating_sub(cur_time);
                            rem.div_ceil(entry.d).saturating_sub(1)
                        }
                        _ => 0,
                    }
                } else {
                    entry.r as u64
                };
                for _ in 0..=repeats {
                    if emitted >= MAX_DASH_SEGMENTS {
                        return Err(EngineError::Other("DASH 分片数量超出安全上限".into()));
                    }
                    let expanded = expand_dash_template(media_pat, &rep.id, bw, cur_num, cur_time);
                    let url = resolve_http_url(&rep.base_url, &expanded)?;
                    items.push(SegItem {
                        url: url.to_string(),
                        byte_range: None,
                        key: None,
                        media_sequence: cur_num as u128,
                    });
                    cur_num = cur_num.saturating_add(1);
                    cur_time = cur_time.saturating_add(entry.d);
                    emitted += 1;
                }
            }
        } else if let (Some(dur), Some(mpd_s)) = (tpl.duration, mpd_duration) {
            if dur == 0 {
                return Err(EngineError::Other(
                    "DASH SegmentTemplate duration 为 0".into(),
                ));
            }
            let count = ((mpd_s * timescale as f64) / dur as f64).ceil() as u64;
            if count > MAX_DASH_SEGMENTS {
                return Err(EngineError::Other("DASH 分片数量超出安全上限".into()));
            }
            for i in 0..count {
                let num = start_num.saturating_add(i);
                let time = i.saturating_mul(dur);
                let expanded = expand_dash_template(media_pat, &rep.id, bw, num, time);
                let url = resolve_http_url(&rep.base_url, &expanded)?;
                items.push(SegItem {
                    url: url.to_string(),
                    byte_range: None,
                    key: None,
                    media_sequence: num as u128,
                });
            }
        } else {
            return Err(EngineError::Other(
                "DASH SegmentTemplate 缺少时间轴或总时长信息".into(),
            ));
        }
    } else if let Some(ref sl) = rep.seg_list {
        if let Some((ref init_src, range)) = sl.initialization {
            let url = resolve_http_url(&rep.base_url, init_src)?;
            items.push(SegItem {
                url: url.to_string(),
                byte_range: range,
                key: None,
                media_sequence: 0,
            });
        }
        for (idx, (media, range)) in sl.segments.iter().enumerate() {
            let url = resolve_http_url(&rep.base_url, media)?;
            items.push(SegItem {
                url: url.to_string(),
                byte_range: *range,
                key: None,
                media_sequence: idx as u128,
            });
        }
    } else {
        items.push(SegItem {
            url: rep.base_url.to_string(),
            byte_range: None,
            key: None,
            media_sequence: 0,
        });
    }

    if items.is_empty() {
        return Err(EngineError::Other("DASH 轨道没有可下载的分片".into()));
    }
    Ok(items)
}

fn dash_variants_from_mpd(base_url: &Url, reps: &[DashRep]) -> Vec<StreamVariant> {
    let mut videos: Vec<&DashRep> = reps
        .iter()
        .filter(|r| r.kind == DashTrackKind::Video)
        .collect();
    let mut audios: Vec<&DashRep> = reps
        .iter()
        .filter(|r| r.kind == DashTrackKind::Audio)
        .collect();
    videos.sort_by_key(|a| std::cmp::Reverse(a.bandwidth.unwrap_or(0)));
    audios.sort_by_key(|a| std::cmp::Reverse(a.bandwidth.unwrap_or(0)));

    let best_audio_url = audios.first().map(|a| with_rep_fragment(base_url, &a.id));

    if !videos.is_empty() {
        return videos
            .into_iter()
            .enumerate()
            .map(|(idx, r)| {
                let resolution = match (r.width, r.height) {
                    (Some(w), Some(h)) => Some(format!("{w}x{h}")),
                    (None, Some(h)) => Some(format!("{h}p")),
                    _ => None,
                };
                let label = match (&resolution, r.bandwidth) {
                    (Some(res), Some(bw)) => format!("{res} · {}", format_bandwidth(bw)),
                    (Some(res), None) => res.clone(),
                    (None, Some(bw)) => format_bandwidth(bw),
                    (None, None) => format!("轨道 {}", idx + 1),
                };
                StreamVariant {
                    id: r.id.clone(),
                    label,
                    url: with_rep_fragment(base_url, &r.id),
                    audio_url: best_audio_url.clone(),
                    bandwidth: r.bandwidth,
                    resolution,
                    codecs: r.codecs.clone(),
                    encrypted: false,
                }
            })
            .collect();
    }

    let source: Vec<&DashRep> = if !audios.is_empty() {
        audios
    } else {
        reps.iter().collect()
    };
    source
        .into_iter()
        .enumerate()
        .map(|(idx, r)| {
            let label = match r.bandwidth {
                Some(bw) => format!("音频 · {}", format_bandwidth(bw)),
                None => format!("轨道 {}", idx + 1),
            };
            StreamVariant {
                id: r.id.clone(),
                label,
                url: with_rep_fragment(base_url, &r.id),
                audio_url: None,
                bandwidth: r.bandwidth,
                resolution: None,
                codecs: r.codecs.clone(),
                encrypted: false,
            }
        })
        .collect()
}

// ---- 对外 API ----

pub async fn inspect_stream(
    client: &Client,
    raw_url: &str,
    headers: &HttpHeaders,
) -> Result<StreamInfo> {
    let origin = probe::validate_url(raw_url)?;
    let (final_url, body) = fetch_text(client, &origin, &origin, headers).await?;
    let stream_type = detect_stream_type(&final_url, &body).ok_or_else(|| {
        EngineError::Other("无法识别的流媒体格式（仅支持 HLS .m3u8 与 DASH .mpd）".into())
    })?;
    let title = title_from_url(&origin);

    let variants = match stream_type {
        "hls" => {
            if body.contains("#EXT-X-STREAM-INF") {
                parse_hls_master(&final_url, &body)?
            } else {
                let (_, encrypted) = parse_hls_media(&final_url, &body)?;
                vec![StreamVariant {
                    id: "0".to_string(),
                    label: "默认画质".to_string(),
                    url: final_url.to_string(),
                    audio_url: None,
                    bandwidth: None,
                    resolution: None,
                    codecs: None,
                    encrypted,
                }]
            }
        }
        "dash" => {
            let (_, reps) = parse_dash_mpd(&final_url, &body)?;
            dash_variants_from_mpd(&final_url, &reps)
        }
        _ => unreachable!(),
    };

    if variants.is_empty() {
        return Err(EngineError::Other("未在流媒体清单中找到可用清晰度".into()));
    }
    Ok(StreamInfo {
        url: origin.to_string(),
        stream_type: stream_type.to_string(),
        title,
        variants,
    })
}

struct TrackJob {
    track_dir: PathBuf,
    idx: usize,
    seg: SegItem,
}

struct ActiveGuard(Arc<AtomicU32>);

impl ActiveGuard {
    fn enter(counter: Arc<AtomicU32>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct SpeedMeter {
    samples: VecDeque<(Instant, u64)>,
}

impl SpeedMeter {
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
        }
    }

    fn update(&mut self, total: u64) -> u64 {
        let now = Instant::now();
        self.samples.push_back((now, total));
        while let Some(&(t, _)) = self.samples.front() {
            if now.duration_since(t) > SPEED_WINDOW && self.samples.len() > 2 {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, b0)), Some(&(t1, b1))) if t1 > t0 => {
                let dt = t1.duration_since(t0).as_secs_f64();
                (b1.saturating_sub(b0) as f64 / dt) as u64
            }
            _ => 0,
        }
    }
}

struct WorkerState {
    client: Client,
    origin_url: Url,
    headers: HttpHeaders,
    limiter: Arc<Limiter>,
    stop: CancellationToken,
    queue: Mutex<VecDeque<TrackJob>>,
    key_cache: tokio::sync::Mutex<HashMap<String, [u8; 16]>>,
    downloaded: AtomicU64,
    active_threads: Arc<AtomicU32>,
}

async fn get_hls_key(state: &WorkerState, key_uri: &str) -> Result<[u8; 16]> {
    let mut cache = state.key_cache.lock().await;
    if let Some(k) = cache.get(key_uri) {
        return Ok(*k);
    }
    let url = probe::validate_url(key_uri)?;
    let out = probe::send_with_safe_redirects(
        &state.client,
        Method::GET,
        &url,
        &state.origin_url,
        &state.headers,
        None,
    )
    .await?;
    let status = out.resp.status();
    let code = status.as_u16();
    if code == 429 || code == 503 {
        return Err(EngineError::RateLimited {
            retry_after_secs: probe::parse_retry_after(out.resp.headers()),
        });
    }
    if !status.is_success() {
        return Err(EngineError::Status(code));
    }
    let bytes = out.resp.bytes().await?;
    if bytes.len() != 16 {
        return Err(EngineError::Other(format!(
            "HLS AES-128 密钥长度异常：期望 16 字节，实际 {} 字节",
            bytes.len()
        )));
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&bytes);
    cache.insert(key_uri.to_string(), key);
    Ok(key)
}

fn seg_file_path(track_dir: &Path, idx: usize) -> PathBuf {
    track_dir.join(format!("{idx:06}.seg"))
}

fn seg_tmp_path(track_dir: &Path, idx: usize) -> PathBuf {
    track_dir.join(format!("{idx:06}.seg.tmp"))
}

async fn download_one_segment(state: &WorkerState, job: &TrackJob) -> Result<()> {
    let seg_path = seg_file_path(&job.track_dir, job.idx);
    let tmp_path = seg_tmp_path(&job.track_dir, job.idx);
    let target_url = probe::validate_url(&job.seg.url)?;
    let range_hdr = job
        .seg
        .byte_range
        .map(|(start, end)| format!("bytes={start}-{end}"));

    let out = probe::send_with_safe_redirects(
        &state.client,
        Method::GET,
        &target_url,
        &state.origin_url,
        &state.headers,
        range_hdr.as_deref(),
    )
    .await?;
    let status = out.resp.status();
    let code = status.as_u16();
    if code == 429 || code == 503 {
        return Err(EngineError::RateLimited {
            retry_after_secs: probe::parse_retry_after(out.resp.headers()),
        });
    }
    if range_hdr.is_some() && code != 206 && !status.is_success() {
        return Err(EngineError::Status(code));
    }
    if !status.is_success() {
        return Err(EngineError::Status(code));
    }

    let mut stream = out.resp.bytes_stream();
    let mut attempt_bytes = 0u64;

    let res: Result<()> = async {
        if let Some(ref key_spec) = job.seg.key {
            let key = get_hls_key(state, &key_spec.uri).await?;
            let iv = key_spec
                .iv
                .unwrap_or_else(|| job.seg.media_sequence.to_be_bytes());
            let mut cipher = Vec::new();
            loop {
                let item = tokio::select! {
                    _ = state.stop.cancelled() => return Ok(()),
                    item = tokio::time::timeout(STALL_TIMEOUT, stream.next()) => match item {
                        Ok(next) => next,
                        Err(_) => return Err(EngineError::Stalled),
                    },
                };
                let Some(item) = item else { break };
                let chunk = item?;
                tokio::select! {
                    _ = state.stop.cancelled() => return Ok(()),
                    _ = state.limiter.acquire(chunk.len()) => {}
                }
                attempt_bytes += chunk.len() as u64;
                state
                    .downloaded
                    .fetch_add(chunk.len() as u64, Ordering::AcqRel);
                cipher.extend_from_slice(&chunk);
            }
            if state.stop.is_cancelled() {
                return Ok(());
            }
            let plain = aes128_cbc_decrypt_pkcs7(&key, &iv, &cipher)?;
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp_path)
                .await?;
            file.write_all(&plain).await?;
            file.flush().await?;
        } else {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp_path)
                .await?;
            loop {
                let item = tokio::select! {
                    _ = state.stop.cancelled() => return Ok(()),
                    item = tokio::time::timeout(STALL_TIMEOUT, stream.next()) => match item {
                        Ok(next) => next,
                        Err(_) => return Err(EngineError::Stalled),
                    },
                };
                let Some(item) = item else { break };
                let chunk = item?;
                tokio::select! {
                    _ = state.stop.cancelled() => return Ok(()),
                    _ = state.limiter.acquire(chunk.len()) => {}
                }
                file.write_all(&chunk).await?;
                attempt_bytes += chunk.len() as u64;
                state
                    .downloaded
                    .fetch_add(chunk.len() as u64, Ordering::AcqRel);
            }
            if state.stop.is_cancelled() {
                return Ok(());
            }
            file.flush().await?;
        }
        Ok(())
    }
    .await;

    if let Err(e) = res {
        if attempt_bytes > 0 {
            let _ = state
                .downloaded
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    Some(cur.saturating_sub(attempt_bytes))
                });
        }
        let _ = fs::remove_file(&tmp_path).await;
        return Err(e);
    }
    if state.stop.is_cancelled() {
        if attempt_bytes > 0 {
            let _ = state
                .downloaded
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    Some(cur.saturating_sub(attempt_bytes))
                });
        }
        let _ = fs::remove_file(&tmp_path).await;
        return Ok(());
    }
    fs::rename(&tmp_path, &seg_path).await?;
    Ok(())
}

async fn segment_worker(state: Arc<WorkerState>) -> Result<()> {
    loop {
        if state.stop.is_cancelled() {
            return Ok(());
        }
        let job = {
            let Ok(mut q) = state.queue.lock() else {
                return Ok(());
            };
            q.pop_front()
        };
        let Some(job) = job else {
            return Ok(());
        };
        let mut attempt = 0u32;
        loop {
            if state.stop.is_cancelled() {
                return Ok(());
            }
            let res = {
                let _active = ActiveGuard::enter(state.active_threads.clone());
                download_one_segment(&state, &job).await
            };
            match res {
                Ok(()) => break,
                Err(e) if e.retryable() && attempt < MAX_RETRIES => {
                    attempt += 1;
                    let delay = match e.retry_after_secs() {
                        Some(secs) => Duration::from_secs(secs.min(30)),
                        None => Duration::from_millis(500u64 << attempt.min(5)),
                    };
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = state.stop.cancelled() => return Ok(()),
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

async fn concat_segments(track_dir: &Path, count: usize, merged_path: &Path) -> Result<()> {
    let mut out = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(merged_path)
        .await?;
    let mut buf = vec![0u8; COPY_BUF_SIZE];
    for idx in 0..count {
        let seg_path = seg_file_path(track_dir, idx);
        let mut input = File::open(&seg_path).await?;
        loop {
            let n = input.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).await?;
        }
    }
    out.flush().await?;
    Ok(())
}

fn ffmpeg_output_format(dest: &Path) -> &'static str {
    let ext = dest
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("mkv") => "matroska",
        Some("webm") => "webm",
        Some("ts") => "mpegts",
        Some("mov") => "mov",
        Some("aac") => "adts",
        Some("mp3") => "mp3",
        _ => "mp4",
    }
}

async fn run_ffmpeg_mux(ffmpeg: &Path, inputs: &[&Path], dest: &Path, part: &Path) -> Result<()> {
    let fmt = ffmpeg_output_format(dest);
    let mut cmd = Command::new(ffmpeg);
    cmd.kill_on_drop(true).args(["-y", "-loglevel", "error"]);
    for input in inputs {
        cmd.arg("-i").arg(input);
    }
    cmd.args(["-c", "copy"]);
    if matches!(fmt, "mp4" | "mov") {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.args(["-f", fmt]).arg(part);
    let output = cmd.output().await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(EngineError::Other(if msg.is_empty() {
            "ffmpeg 混流失败".into()
        } else {
            format!("ffmpeg 混流失败: {msg}")
        }));
    }
    Ok(())
}

async fn resolve_tracks(
    client: &Client,
    spec: &StreamSpec,
    origin_url: &Url,
) -> Result<(Vec<SegItem>, Option<Vec<SegItem>>)> {
    let (var_raw, var_rep_id) = strip_rep_fragment(&spec.variant_url);
    let var_url = probe::validate_url(&var_raw)?;

    if spec.stream_type.eq_ignore_ascii_case("dash") {
        let (final_url, mpd_text) = fetch_text(client, &var_url, origin_url, &spec.headers).await?;
        let (mpd_dur, reps) = parse_dash_mpd(&final_url, &mpd_text)?;
        let video_rep = if let Some(ref id) = var_rep_id {
            reps.iter()
                .find(|r| r.id == *id)
                .ok_or_else(|| EngineError::Other(format!("DASH 清单中未找到轨道 {id}")))?
        } else {
            reps.iter()
                .filter(|r| r.kind == DashTrackKind::Video)
                .max_by_key(|r| r.bandwidth.unwrap_or(0))
                .or_else(|| reps.first())
                .ok_or_else(|| EngineError::Other("DASH 清单中未找到可用轨道".into()))?
        };
        let main_segs = build_dash_segments(video_rep, mpd_dur)?;

        let audio_segs = if let Some(ref raw_audio) = spec.audio_url {
            let (aud_raw, aud_rep_id) = strip_rep_fragment(raw_audio);
            let aud_url = probe::validate_url(&aud_raw)?;
            let (aud_dur, aud_reps_owned);
            let aud_reps = if aud_url == var_url {
                &reps
            } else {
                let (afinal, atext) =
                    fetch_text(client, &aud_url, origin_url, &spec.headers).await?;
                let parsed = parse_dash_mpd(&afinal, &atext)?;
                aud_dur = parsed.0;
                aud_reps_owned = parsed.1;
                let aud_rep = if let Some(ref id) = aud_rep_id {
                    aud_reps_owned.iter().find(|r| r.id == *id)
                } else {
                    aud_reps_owned
                        .iter()
                        .filter(|r| r.kind == DashTrackKind::Audio)
                        .max_by_key(|r| r.bandwidth.unwrap_or(0))
                }
                .ok_or_else(|| EngineError::Other("DASH 音频清单中未找到可用音轨".into()))?;
                return Ok((main_segs, Some(build_dash_segments(aud_rep, aud_dur)?)));
            };
            let aud_rep = if let Some(ref id) = aud_rep_id {
                aud_reps.iter().find(|r| r.id == *id)
            } else {
                aud_reps
                    .iter()
                    .filter(|r| r.kind == DashTrackKind::Audio)
                    .max_by_key(|r| r.bandwidth.unwrap_or(0))
            }
            .ok_or_else(|| EngineError::Other("DASH 清单中未找到可用音轨".into()))?;
            Some(build_dash_segments(aud_rep, mpd_dur)?)
        } else {
            None
        };
        return Ok((main_segs, audio_segs));
    }

    // HLS：如果传入的是 Master Playlist 则自动选取最高带宽清晰度
    let (final_url, body) = fetch_text(client, &var_url, origin_url, &spec.headers).await?;
    let (main_segs, auto_audio) = if body.contains("#EXT-X-STREAM-INF") {
        let variants = parse_hls_master(&final_url, &body)?;
        let first = variants
            .first()
            .ok_or_else(|| EngineError::Other("HLS Master 播放列表为空".into()))?;
        let v_url = probe::validate_url(&first.url)?;
        let (v_final, v_body) = fetch_text(client, &v_url, origin_url, &spec.headers).await?;
        let (segs, _) = parse_hls_media(&v_final, &v_body)?;
        (segs, first.audio_url.clone())
    } else {
        let (segs, _) = parse_hls_media(&final_url, &body)?;
        (segs, None)
    };

    let audio_url = spec.audio_url.clone().or(auto_audio);
    let audio_segs = if let Some(ref aud_raw) = audio_url {
        let a_url = probe::validate_url(aud_raw)?;
        let (a_final, a_body) = fetch_text(client, &a_url, origin_url, &spec.headers).await?;
        let (segs, _) = parse_hls_media(&a_final, &a_body)?;
        Some(segs)
    } else {
        None
    };

    Ok((main_segs, audio_segs))
}

pub async fn run_stream(
    client: &Client,
    spec: StreamSpec,
    limiter: Arc<Limiter>,
    cancel: CancellationToken,
    on_progress: download::ProgressFn,
) -> Result<download::Outcome> {
    let origin_url = probe::validate_url(&spec.url)?;
    let (main_segs, audio_segs) = resolve_tracks(client, &spec, &origin_url).await?;
    let has_audio = audio_segs.is_some();

    if has_audio && !spec.ffmpeg_path.as_deref().is_some_and(|p| p.is_file()) {
        return Err(EngineError::Other("合并分离音视频轨需要 ffmpeg".into()));
    }

    if let Some(parent) = spec.dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).await?;
        }
    }

    let tmp_root = temp_dir(&spec.dest);
    let main_dir = tmp_root.join(if has_audio { "video" } else { "main" });
    let audio_dir = tmp_root.join("audio");
    fs::create_dir_all(&main_dir).await?;
    if has_audio {
        fs::create_dir_all(&audio_dir).await?;
    }

    let mut pending = VecDeque::new();
    let mut resumed_bytes = 0u64;

    for (idx, seg) in main_segs.iter().enumerate() {
        let p = seg_file_path(&main_dir, idx);
        if let Ok(meta) = fs::metadata(&p).await {
            if meta.is_file() && meta.len() > 0 {
                resumed_bytes += meta.len();
                continue;
            }
        }
        pending.push_back(TrackJob {
            track_dir: main_dir.clone(),
            idx,
            seg: seg.clone(),
        });
    }
    if let Some(ref aud) = audio_segs {
        for (idx, seg) in aud.iter().enumerate() {
            let p = seg_file_path(&audio_dir, idx);
            if let Ok(meta) = fs::metadata(&p).await {
                if meta.is_file() && meta.len() > 0 {
                    resumed_bytes += meta.len();
                    continue;
                }
            }
            pending.push_back(TrackJob {
                track_dir: audio_dir.clone(),
                idx,
                seg: seg.clone(),
            });
        }
    }

    let stop = cancel.child_token();
    let state = Arc::new(WorkerState {
        client: client.clone(),
        origin_url,
        headers: spec.headers.clone(),
        limiter,
        stop: stop.clone(),
        queue: Mutex::new(pending),
        key_cache: tokio::sync::Mutex::new(HashMap::new()),
        downloaded: AtomicU64::new(resumed_bytes),
        active_threads: Arc::new(AtomicU32::new(0)),
    });

    let workers = spec.connections.clamp(1, MAX_CONNECTIONS);
    let mut set: JoinSet<Result<()>> = JoinSet::new();
    for _ in 0..workers {
        set.spawn(segment_worker(state.clone()));
    }

    let mut first_err: Option<EngineError> = None;
    let mut meter = SpeedMeter::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            res = set.join_next() => match res {
                None => break,
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(e))) => {
                    first_err.get_or_insert(e);
                    stop.cancel();
                }
                Some(Err(join)) => {
                    first_err.get_or_insert(EngineError::Other(format!("流媒体下载线程异常: {join}")));
                    stop.cancel();
                }
            },
            _ = ticker.tick() => {
                let total = state.downloaded.load(Ordering::Acquire);
                on_progress(download::Progress {
                    downloaded: total,
                    speed: meter.update(total),
                    segments: Vec::new(),
                    restarted: false,
                    active_threads: state.active_threads.load(Ordering::Acquire),
                });
            }
        }
    }

    let final_dl = state.downloaded.load(Ordering::Acquire);
    on_progress(download::Progress {
        downloaded: final_dl,
        speed: 0,
        segments: Vec::new(),
        restarted: false,
        active_threads: 0,
    });

    if let Some(e) = first_err {
        return Err(e);
    }
    if cancel.is_cancelled() {
        return Ok(download::Outcome::Paused);
    }

    // ---- 合并与原子落盘 ----
    let part = download::part_path(&spec.dest);
    let ffmpeg = spec.ffmpeg_path.as_deref().filter(|p| p.is_file());

    if let Some(ref aud) = audio_segs {
        let Some(ffmpeg_bin) = ffmpeg else {
            return Err(EngineError::Other("合并分离音视频轨需要 ffmpeg".into()));
        };
        let video_merged = tmp_root.join("video.merged");
        let audio_merged = tmp_root.join("audio.merged");
        concat_segments(&main_dir, main_segs.len(), &video_merged).await?;
        concat_segments(&audio_dir, aud.len(), &audio_merged).await?;
        if let Err(e) = run_ffmpeg_mux(
            ffmpeg_bin,
            &[&video_merged, &audio_merged],
            &spec.dest,
            &part,
        )
        .await
        {
            let _ = fs::remove_file(&part).await;
            return Err(e);
        }
        fs::rename(&part, &spec.dest).await?;
    } else {
        let main_merged = tmp_root.join("main.merged");
        concat_segments(&main_dir, main_segs.len(), &main_merged).await?;
        let mut muxed = false;
        if let Some(ffmpeg_bin) = ffmpeg {
            match run_ffmpeg_mux(ffmpeg_bin, &[&main_merged], &spec.dest, &part).await {
                Ok(()) => {
                    if fs::metadata(&part).await.is_ok_and(|m| m.len() > 0) {
                        fs::rename(&part, &spec.dest).await?;
                        muxed = true;
                    }
                }
                Err(e) => {
                    tracing::warn!("ffmpeg 单轨混流失败，回退为顺序合并: {e}");
                    let _ = fs::remove_file(&part).await;
                }
            }
        }
        if !muxed {
            fs::rename(&main_merged, &spec.dest).await?;
        }
    }

    let total = fs::metadata(&spec.dest).await?.len();
    cleanup_temp(&spec.dest);
    Ok(download::Outcome::Completed { total })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use axum::body::Body;
    use axum::extract::Path as AxumPath;
    use axum::http::{header, StatusCode};
    use axum::response::Response;
    use axum::routing::get;
    use axum::Router;
    use sha2::{Digest, Sha256};

    use super::*;

    fn sub_bytes(s: &mut [u8; 16]) {
        for b in s.iter_mut() {
            *b = SBOX[*b as usize];
        }
    }

    fn shift_rows(s: &mut [u8; 16]) {
        let t = s[1];
        s[1] = s[5];
        s[5] = s[9];
        s[9] = s[13];
        s[13] = t;
        s.swap(2, 10);
        s.swap(6, 14);
        let t = s[15];
        s[15] = s[11];
        s[11] = s[7];
        s[7] = s[3];
        s[3] = t;
    }

    fn mix_columns(s: &mut [u8; 16]) {
        for c in 0..4 {
            let i = c * 4;
            let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
            s[i] = gf_mul(a0, 2) ^ gf_mul(a1, 3) ^ a2 ^ a3;
            s[i + 1] = a0 ^ gf_mul(a1, 2) ^ gf_mul(a2, 3) ^ a3;
            s[i + 2] = a0 ^ a1 ^ gf_mul(a2, 2) ^ gf_mul(a3, 3);
            s[i + 3] = gf_mul(a0, 3) ^ a1 ^ a2 ^ gf_mul(a3, 2);
        }
    }

    fn aes128_encrypt_block(round_keys: &[[u8; 16]; 11], input: &[u8; 16]) -> [u8; 16] {
        let mut state = *input;
        add_round_key(&mut state, &round_keys[0]);
        for rk in round_keys.iter().take(10).skip(1) {
            sub_bytes(&mut state);
            shift_rows(&mut state);
            mix_columns(&mut state);
            add_round_key(&mut state, rk);
        }
        sub_bytes(&mut state);
        shift_rows(&mut state);
        add_round_key(&mut state, &round_keys[10]);
        state
    }

    fn aes128_cbc_encrypt_pkcs7(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let rks = aes128_expand_key(key);
        let pad_len = 16 - (plain.len() % 16);
        let mut padded = plain.to_vec();
        padded.resize(plain.len() + pad_len, pad_len as u8);
        let mut out = Vec::with_capacity(padded.len());
        let mut prev = *iv;
        for chunk in padded.as_chunks::<16>().0 {
            let mut block = [0u8; 16];
            for i in 0..16 {
                block[i] = chunk[i] ^ prev[i];
            }
            let enc = aes128_encrypt_block(&rks, &block);
            out.extend_from_slice(&enc);
            prev = enc;
        }
        out
    }

    #[test]
    fn aes128_fips197_vectors_and_inv_sbox() {
        for i in 0..256 {
            assert_eq!(INV_SBOX[SBOX[i] as usize], i as u8);
        }
        // FIPS 197 Appendix B
        let key_b: [u8; 16] = hex::decode("2b7e151628aed2a6abf7158809cf4f3c")
            .unwrap()
            .try_into()
            .unwrap();
        let pt_b: [u8; 16] = hex::decode("3243f6a8885a308d313198a2e0370734")
            .unwrap()
            .try_into()
            .unwrap();
        let ct_b: [u8; 16] = hex::decode("3925841d02dc09fbdc118597196a0b32")
            .unwrap()
            .try_into()
            .unwrap();
        let rks_b = aes128_expand_key(&key_b);
        assert_eq!(aes128_encrypt_block(&rks_b, &pt_b), ct_b);
        assert_eq!(aes128_decrypt_block(&rks_b, &ct_b), pt_b);

        // FIPS 197 Appendix C.1
        let key_c: [u8; 16] = hex::decode("000102030405060708090a0b0c0d0e0f")
            .unwrap()
            .try_into()
            .unwrap();
        let pt_c: [u8; 16] = hex::decode("00112233445566778899aabbccddeeff")
            .unwrap()
            .try_into()
            .unwrap();
        let ct_c: [u8; 16] = hex::decode("69c4e0d86a7b0430d8cdb78070b4c55a")
            .unwrap()
            .try_into()
            .unwrap();
        let rks_c = aes128_expand_key(&key_c);
        assert_eq!(aes128_encrypt_block(&rks_c, &pt_c), ct_c);
        assert_eq!(aes128_decrypt_block(&rks_c, &ct_c), pt_c);
    }

    #[test]
    fn pkcs7_edge_cases() {
        let mut full_block = vec![16u8; 16];
        pkcs7_unpad(&mut full_block).unwrap();
        assert!(full_block.is_empty());

        let mut single_pad = vec![1, 2, 3, 1];
        pkcs7_unpad(&mut single_pad).unwrap();
        assert_eq!(single_pad, vec![1, 2, 3]);

        assert!(pkcs7_unpad(&mut vec![]).is_err());
        assert!(pkcs7_unpad(&mut vec![0u8; 16]).is_err());
        assert!(pkcs7_unpad(&mut vec![17u8; 16]).is_err());
        assert!(pkcs7_unpad(&mut vec![1, 2, 3, 2]).is_err());
        assert!(pkcs7_unpad(&mut vec![4, 4, 4]).is_err());
    }

    #[test]
    fn parse_hls_master_variants() {
        let base = Url::parse("https://example.com/hls/master.m3u8").unwrap();
        let m3u8 = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=YES,URI=\"audio/en.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS=\"avc1.4d401e,mp4a.40.2\",AUDIO=\"aud\"
low/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\",AUDIO=\"aud\"
high/index.m3u8
";
        let vars = parse_hls_master(&base, m3u8).unwrap();
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0].resolution.as_deref(), Some("1920x1080"));
        assert_eq!(vars[0].bandwidth, Some(4_500_000));
        assert_eq!(vars[0].url, "https://example.com/hls/high/index.m3u8");
        assert_eq!(
            vars[0].audio_url.as_deref(),
            Some("https://example.com/hls/audio/en.m3u8")
        );
        assert_eq!(vars[1].url, "https://example.com/hls/low/index.m3u8");
    }

    #[test]
    fn parse_hls_rejects_sample_aes() {
        let base = Url::parse("https://example.com/index.m3u8").unwrap();
        let m3u8 = "\
#EXTM3U
#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"key.bin\"
seg0.ts
";
        assert!(parse_hls_media(&base, m3u8).is_err());
    }

    #[test]
    fn parse_dash_segment_template_and_drm_rejection() {
        let base = Url::parse("https://cdn.example.com/dash/stream.mpd").unwrap();
        let mpd = r#"<?xml version="1.0"?>
<MPD mediaPresentationDuration="PT6S">
  <Period>
    <AdaptationSet contentType="video" mimeType="video/mp4">
      <SegmentTemplate timescale="1000" duration="2000" startNumber="1"
                       initialization="$RepresentationID$/init.mp4"
                       media="$RepresentationID$/seg-$Number%05d$.m4s" />
      <Representation id="v1080" bandwidth="4000000" width="1920" height="1080" codecs="avc1.640028"/>
      <Representation id="v720" bandwidth="2000000" width="1280" height="720" codecs="avc1.4d401f"/>
    </AdaptationSet>
    <AdaptationSet contentType="audio" mimeType="audio/mp4">
      <SegmentTemplate timescale="1000" duration="2000" startNumber="1"
                       initialization="a/init.mp4"
                       media="a/seg-$Number%05d$.m4s" />
      <Representation id="a128" bandwidth="128000" codecs="mp4a.40.2"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let (dur, reps) = parse_dash_mpd(&base, mpd).unwrap();
        assert_eq!(dur, Some(6.0));
        let vars = dash_variants_from_mpd(&base, &reps);
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0].id, "v1080");
        assert!(vars[0].audio_url.is_some());
        let segs = build_dash_segments(&reps[0], dur).unwrap();
        assert_eq!(segs.len(), 4);
        assert_eq!(segs[0].url, "https://cdn.example.com/dash/v1080/init.mp4");
        assert_eq!(
            segs[1].url,
            "https://cdn.example.com/dash/v1080/seg-00001.m4s"
        );
        assert_eq!(
            segs[3].url,
            "https://cdn.example.com/dash/v1080/seg-00003.m4s"
        );

        let drm_mpd = r#"<MPD><Period><AdaptationSet contentType="video">
            <ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/>
            <Representation id="v1" bandwidth="1000"/>
        </AdaptationSet></Period></MPD>"#;
        let err = parse_dash_mpd(&base, drm_mpd).unwrap_err();
        assert!(err.to_string().contains("DRM"));
    }

    #[tokio::test]
    async fn hls_aes128_download_decrypt_and_resume() {
        let key: [u8; 16] = [
            0x10, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0xff, 0x01,
        ];
        let seg0_plain = (0..500u32).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let seg1_plain = (0..1024u32)
            .map(|i| ((i * 7 + 3) % 256) as u8)
            .collect::<Vec<_>>();
        let seg2_plain = b"final-hls-segment-data!".to_vec();

        // seq 10 使用默认大端 sequence IV；seq 11 使用显式 IV
        let explicit_iv: [u8; 16] = [0xab; 16];
        let seg0_enc = aes128_cbc_encrypt_pkcs7(&key, &10u128.to_be_bytes(), &seg0_plain);
        let seg1_enc = aes128_cbc_encrypt_pkcs7(&key, &11u128.to_be_bytes(), &seg1_plain);
        let seg2_enc = aes128_cbc_encrypt_pkcs7(&key, &explicit_iv, &seg2_plain);

        let mut expected = Vec::new();
        expected.extend_from_slice(&seg0_plain);
        expected.extend_from_slice(&seg1_plain);
        expected.extend_from_slice(&seg2_plain);

        let seg0_hits = Arc::new(AtomicUsize::new(0));
        let key_hits = Arc::new(AtomicUsize::new(0));
        let s0_hits_clone = seg0_hits.clone();
        let key_hits_clone = key_hits.clone();

        let playlist = format!(
            "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-MEDIA-SEQUENCE:10\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"/enc.key\"\n\
seg0.ts\n\
seg1.ts\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"/enc.key\",IV=0x{}\n\
seg2.ts\n",
            hex::encode(explicit_iv)
        );

        let data_map: Arc<HashMap<String, Vec<u8>>> = Arc::new(HashMap::from([
            ("seg0.ts".to_string(), seg0_enc),
            ("seg1.ts".to_string(), seg1_enc),
            ("seg2.ts".to_string(), seg2_enc),
        ]));

        let app = Router::new()
            .route(
                "/playlist.m3u8",
                get({
                    let pl = playlist.clone();
                    move || {
                        let pl = pl.clone();
                        async move {
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
                                .body(Body::from(pl))
                                .unwrap()
                        }
                    }
                }),
            )
            .route(
                "/enc.key",
                get(move || {
                    key_hits_clone.fetch_add(1, Ordering::SeqCst);
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(Body::from(key.to_vec()))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/{name}",
                get(move |AxumPath(name): AxumPath<String>| {
                    let map = data_map.clone();
                    let s0 = s0_hits_clone.clone();
                    async move {
                        if name == "seg0.ts" {
                            s0.fetch_add(1, Ordering::SeqCst);
                        }
                        match map.get(&name) {
                            Some(bytes) => Response::builder()
                                .status(StatusCode::OK)
                                .body(Body::from(bytes.clone()))
                                .unwrap(),
                            None => Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(Body::empty())
                                .unwrap(),
                        }
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = probe::build_no_redirect_client(None).unwrap();
        let url = format!("http://{addr}/playlist.m3u8");
        let info = inspect_stream(&client, &url, &HttpHeaders::default())
            .await
            .unwrap();
        assert_eq!(info.stream_type, "hls");
        assert_eq!(info.variants.len(), 1);
        assert!(info.variants[0].encrypted);

        // 1) 全新加密下载与 SHA-256 校验
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("video.ts");
        let outcome = run_stream(
            &client,
            StreamSpec {
                url: url.clone(),
                variant_url: info.variants[0].url.clone(),
                audio_url: None,
                stream_type: "hls".into(),
                dest: dest.clone(),
                connections: 4,
                headers: HttpHeaders::default(),
                ffmpeg_path: None,
            },
            Limiter::new(0),
            CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            download::Outcome::Completed {
                total: expected.len() as u64
            }
        );
        let actual = std::fs::read(&dest).unwrap();
        assert_eq!(Sha256::digest(&actual), Sha256::digest(&expected));
        assert_eq!(
            key_hits.load(Ordering::SeqCst),
            1,
            "同 URI 密钥应缓存仅请求 1 次"
        );
        assert!(!temp_dir(&dest).exists());

        // 2) 断点续传跳过已存在的完整 .seg
        seg0_hits.store(0, Ordering::SeqCst);
        let dest2 = dir.path().join("resume.ts");
        let main_dir = temp_dir(&dest2).join("main");
        std::fs::create_dir_all(&main_dir).unwrap();
        std::fs::write(seg_file_path(&main_dir, 0), &seg0_plain).unwrap();

        let outcome2 = run_stream(
            &client,
            StreamSpec {
                url,
                variant_url: info.variants[0].url.clone(),
                audio_url: None,
                stream_type: "hls".into(),
                dest: dest2.clone(),
                connections: 4,
                headers: HttpHeaders::default(),
                ffmpeg_path: None,
            },
            Limiter::new(0),
            CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
        assert_eq!(
            outcome2,
            download::Outcome::Completed {
                total: expected.len() as u64
            }
        );
        assert_eq!(
            seg0_hits.load(Ordering::SeqCst),
            0,
            "已完成的 seg0 应跳过下载"
        );
        let actual2 = std::fs::read(&dest2).unwrap();
        assert_eq!(Sha256::digest(&actual2), Sha256::digest(&expected));
    }
}
