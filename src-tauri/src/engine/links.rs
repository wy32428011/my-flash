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

fn parse_http_url(raw: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    match parsed.scheme() {
        "http" | "https" => Some(parsed),
        _ => None,
    }
}

fn host_matches(host: &str, domain: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == domain || h.ends_with(&format!(".{domain}"))
}

/// 识别 HuggingFace 相关域名（`huggingface.co`、`hf.co`、`hf-mirror.com` 及子域）。
pub fn is_huggingface_url(url: &str) -> bool {
    let Some(parsed) = parse_http_url(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    host_matches(host, "huggingface.co")
        || host_matches(host, "hf.co")
        || host_matches(host, "hf-mirror.com")
}

/// 将 HuggingFace 链接路径中的 `/blob/` 规范化为 `/resolve/`，保留 query 与 fragment。
pub fn normalize_hf_url(url: &str) -> String {
    if !is_huggingface_url(url) {
        return url.to_string();
    }
    let Some(mut parsed) = parse_http_url(url) else {
        return url.to_string();
    };
    let path = parsed.path();
    if !path.contains("/blob/") {
        return url.to_string();
    }
    let next = path.replacen("/blob/", "/resolve/", 1);
    parsed.set_path(&next);
    parsed.to_string()
}

/// 当镜像地址为合法 `https://` 且原链接为 `huggingface.co`/`hf.co` 时替换 origin，保留路径与 query。
pub fn rewrite_hf_mirror(url: &str, mirror: &str) -> String {
    let mirror = mirror.trim();
    if mirror.is_empty() {
        return url.to_string();
    }
    let Some(mirror_url) = parse_http_url(mirror) else {
        return url.to_string();
    };
    if mirror_url.scheme() != "https" || mirror_url.host_str().is_none() {
        return url.to_string();
    }
    let Some(src) = parse_http_url(url) else {
        return url.to_string();
    };
    let Some(host) = src.host_str() else {
        return url.to_string();
    };
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h != "huggingface.co" && h != "www.huggingface.co" && h != "hf.co" {
        return url.to_string();
    }
    let mut out = mirror_url;
    let _ = out.set_username("");
    let _ = out.set_password(None);
    let prefix = out.path().trim_end_matches('/');
    let new_path = if prefix.is_empty() {
        src.path().to_string()
    } else {
        format!("{prefix}{}", src.path())
    };
    out.set_path(&new_path);
    out.set_query(src.query());
    out.set_fragment(src.fragment());
    out.to_string()
}

/// 判断链接路径（忽略 query/fragment）是否以 `.m3u8` 或 `.mpd` 结尾。
pub fn is_stream_url(url: &str) -> bool {
    let Some(parsed) = parse_http_url(url) else {
        return false;
    };
    let lower = parsed.path().to_ascii_lowercase();
    lower.ends_with(".m3u8") || lower.ends_with(".mpd")
}

/// 识别常见在线视频页面站点。
pub fn is_video_page_url(url: &str) -> bool {
    let Some(parsed) = parse_http_url(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    const DOMAINS: [&str; 10] = [
        "youtube.com",
        "youtu.be",
        "bilibili.com",
        "b23.tv",
        "x.com",
        "twitter.com",
        "tiktok.com",
        "reddit.com",
        "vimeo.com",
        "twitch.tv",
    ];
    DOMAINS.iter().any(|d| host_matches(host, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huggingface_detection_and_normalization() {
        assert!(is_huggingface_url(
            "https://huggingface.co/org/repo/blob/main/model.gguf"
        ));
        assert!(is_huggingface_url(
            "https://cdn-lfs.huggingface.co/repos/ab/cd"
        ));
        assert!(is_huggingface_url("https://hf.co/org/repo/resolve/main/a"));
        assert!(is_huggingface_url(
            "https://hf-mirror.com/org/repo/resolve/main/a"
        ));
        assert!(!is_huggingface_url(
            "https://evil-huggingface.co/blob/main/a"
        ));
        assert!(!is_huggingface_url("file:///huggingface.co/blob/main/a"));

        assert_eq!(
            normalize_hf_url(
                "https://huggingface.co/meta/llama/blob/main/model.gguf?download=true#sec"
            ),
            "https://huggingface.co/meta/llama/resolve/main/model.gguf?download=true#sec"
        );
        assert_eq!(
            normalize_hf_url("https://hf.co/org/repo/blob/main/sub/blob/file.safetensors"),
            "https://hf.co/org/repo/resolve/main/sub/blob/file.safetensors"
        );
        assert_eq!(
            normalize_hf_url("https://example.com/org/repo/blob/main/file.txt"),
            "https://example.com/org/repo/blob/main/file.txt"
        );
    }

    #[test]
    fn mirror_rewrite_rules() {
        assert_eq!(
            rewrite_hf_mirror(
                "https://huggingface.co/org/repo/resolve/main/m.gguf?download=1#h",
                "https://hf-mirror.com"
            ),
            "https://hf-mirror.com/org/repo/resolve/main/m.gguf?download=1#h"
        );
        assert_eq!(
            rewrite_hf_mirror(
                "https://hf.co/org/repo/resolve/main/m.gguf?x=1",
                "https://mirror.example.com:8443/mirror/"
            ),
            "https://mirror.example.com:8443/mirror/org/repo/resolve/main/m.gguf?x=1"
        );
        // 仅允许 https 镜像，拒绝 http 降级
        assert_eq!(
            rewrite_hf_mirror(
                "https://huggingface.co/org/repo/resolve/main/m.gguf",
                "http://127.0.0.1:8080/mirror/"
            ),
            "https://huggingface.co/org/repo/resolve/main/m.gguf"
        );
        // CDN 子域与非 HF 域名不重写；非法/空镜像不重写
        assert_eq!(
            rewrite_hf_mirror(
                "https://cdn-lfs.huggingface.co/repos/a/b",
                "https://hf-mirror.com"
            ),
            "https://cdn-lfs.huggingface.co/repos/a/b"
        );
        assert_eq!(
            rewrite_hf_mirror("https://example.com/a/b", "https://hf-mirror.com"),
            "https://example.com/a/b"
        );
        assert_eq!(
            rewrite_hf_mirror("https://huggingface.co/a/b", "ftp://bad.mirror"),
            "https://huggingface.co/a/b"
        );
        assert_eq!(
            rewrite_hf_mirror("https://huggingface.co/a/b", "  "),
            "https://huggingface.co/a/b"
        );
    }

    #[test]
    fn stream_and_video_page_detection() {
        assert!(is_stream_url(
            "https://cdn.example.com/live/master.M3U8?token=abc#x"
        ));
        assert!(is_stream_url("http://example.com/video/manifest.mpd?v=2"));
        assert!(!is_stream_url("https://example.com/video.mp4?ext=.m3u8"));
        assert!(!is_stream_url("file:///tmp/a.m3u8"));

        assert!(is_video_page_url(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        ));
        assert!(is_video_page_url("https://youtu.be/dQw4w9WgXcQ"));
        assert!(is_video_page_url(
            "https://www.bilibili.com/video/BV1xx411c7mD"
        ));
        assert!(is_video_page_url("https://b23.tv/abc123"));
        assert!(is_video_page_url("https://x.com/user/status/123"));
        assert!(is_video_page_url("https://twitter.com/user/status/123"));
        assert!(is_video_page_url("https://www.tiktok.com/@a/video/1"));
        assert!(is_video_page_url(
            "https://www.reddit.com/r/rust/comments/1/x/"
        ));
        assert!(is_video_page_url("https://vimeo.com/123456"));
        assert!(is_video_page_url("https://www.twitch.tv/videos/123456"));
        assert!(!is_video_page_url("https://notyoutube.com/watch?v=1"));
        assert!(!is_video_page_url("https://example.com/file.mp4"));
    }
}
