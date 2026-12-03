//! 链接识别:http/https、magnet、迅雷专用链 `thunder://`。

use base64::Engine as _;

use super::error::{EngineError, Result};
use super::probe;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    Http(String),
    Magnet(String),
}

fn has_prefix_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// 解码 `thunder://base64(AA<真实链接>ZZ)`。
pub fn decode_thunder(raw: &str) -> Result<String> {
    let s = raw.trim();
    if !has_prefix_ci(s, "thunder://") {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    let body = s["thunder://".len()..].trim_end_matches('/');
    let bad = || EngineError::Other("迅雷链接解码失败".into());
    // 部分来源会对 base64 做 URL 编码或使用 url-safe 字母表
    let body = percent_encoding::percent_decode_str(body)
        .decode_utf8()
        .map_err(|_| bad())?
        .replace('-', "+")
        .replace('_', "/");
    let trimmed = body.trim_end_matches('=');
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(trimmed)
        .map_err(|_| bad())?;
    let text = String::from_utf8(bytes).map_err(|_| bad())?;
    let inner = text
        .strip_prefix("AA")
        .and_then(|t| t.strip_suffix("ZZ"))
        .ok_or_else(bad)?
        .trim();
    if inner.is_empty() {
        return Err(bad());
    }
    Ok(inner.to_string())
}

/// 从 magnet 链接取 BTv1 info_hash(40 位小写 hex)。
pub fn magnet_info_hash(raw: &str) -> Option<String> {
    let s = raw.trim();
    if !has_prefix_ci(s, "magnet:?") {
        return None;
    }
    let m = librqbit::Magnet::parse(s).ok()?;
    m.as_id20().map(|h| h.as_string())
}

pub fn is_magnet(raw: &str) -> bool {
    magnet_info_hash(raw).is_some()
}

/// 规范化用户输入的链接。thunder 解出的链接按真实链接处理;其他 scheme 一律拒绝。
pub fn normalize_link(raw: &str) -> Result<LinkKind> {
    let s = raw.trim();
    let target = if has_prefix_ci(s, "thunder://") {
        decode_thunder(s)?
    } else {
        s.to_string()
    };
    if is_magnet(&target) {
        return Ok(LinkKind::Magnet(target));
    }
    if has_prefix_ci(&target, "magnet:") {
        return Err(EngineError::InvalidUrl("无效的磁力链接".into()));
    }
    if has_prefix_ci(&target, "ftp://") {
        return Err(EngineError::Other("暂不支持 FTP 链接".into()));
    }
    probe::validate_url(&target)?;
    Ok(LinkKind::Http(target))
}

/// 剪贴板/命令行:文本是单个受支持链接(http/https/magnet/thunder)时返回它(原文)。
pub fn single_link(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() || t.len() > 8192 || t.contains(char::is_whitespace) {
        return None;
    }
    normalize_link(t).ok().map(|_| t.to_string())
}

pub fn magnet_from(info_hash: &str, name: &str) -> String {
    let dn = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    format!("magnet:?xt=urn:btih:{info_hash}&dn={dn}")
}
