use reqwest::header::{
    HeaderMap, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG,
    LAST_MODIFIED, RANGE,
};
use reqwest::Client;
use serde::Serialize;

use super::error::{EngineError, Result};
use super::filename;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    /// 跟随重定向后的最终地址
    pub url: String,
    pub size: Option<u64>,
    pub accept_ranges: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub file_name: String,
}

/// 仅允许 http/https。
pub fn validate_url(raw: &str) -> Result<url::Url> {
    let parsed =
        url::Url::parse(raw.trim()).map_err(|_| EngineError::InvalidUrl(raw.to_string()))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        _ => Err(EngineError::InvalidUrl(raw.to_string())),
    }
}

fn header_str(h: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn content_length(h: &HeaderMap) -> Option<u64> {
    header_str(h, CONTENT_LENGTH).and_then(|v| v.trim().parse().ok())
}

fn bytes_accepted(h: &HeaderMap) -> bool {
    header_str(h, ACCEPT_RANGES)
        .map(|v| v.to_ascii_lowercase().contains("bytes"))
        .unwrap_or(false)
}

fn name_from(h: &HeaderMap, final_url: &url::Url) -> String {
    let raw = header_str(h, CONTENT_DISPOSITION)
        .and_then(|v| filename::from_content_disposition(&v))
        .or_else(|| filename::from_url(final_url))
        .unwrap_or_default();
    filename::sanitize(&raw)
}

/// 先 HEAD,信息不全时回退为 `Range: bytes=0-0` 的 GET。
pub async fn probe(client: &Client, raw_url: &str) -> Result<Probe> {
    let url = validate_url(raw_url)?;

    if let Ok(resp) = client.head(url.clone()).send().await {
        if resp.status().is_success() {
            let h = resp.headers();
            let size = content_length(h);
            if size.is_some() && bytes_accepted(h) {
                return Ok(Probe {
                    file_name: name_from(h, resp.url()),
                    url: resp.url().to_string(),
                    size,
                    accept_ranges: true,
                    etag: header_str(h, ETAG),
                    last_modified: header_str(h, LAST_MODIFIED),
                });
            }
        }
    }

    let resp = client.get(url).header(RANGE, "bytes=0-0").send().await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(EngineError::Status(status.as_u16()));
    }
    let h = resp.headers();
    let (size, accept_ranges) = if status.as_u16() == 206 {
        let total = header_str(h, CONTENT_RANGE)
            .and_then(|v| v.rsplit('/').next().map(str::to_string))
            .and_then(|v| v.trim().parse::<u64>().ok());
        (total, total.is_some())
    } else {
        (content_length(h), false)
    };
    // 不读取响应体,直接丢弃连接
    Ok(Probe {
        file_name: name_from(h, resp.url()),
        url: resp.url().to_string(),
        size,
        accept_ranges,
        etag: header_str(h, ETAG),
        last_modified: header_str(h, LAST_MODIFIED),
    })
}

pub fn build_client(proxy: Option<&str>) -> Result<Client> {
    let mut b = Client::builder()
        .user_agent(concat!("my-flash/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(30))
        // 多线程下载要求每段一条独立 TCP 连接,HTTP/2 会把它们复用到一条连接上
        .http1_only()
        .pool_max_idle_per_host(64)
        .tcp_nodelay(true);
    if let Some(p) = proxy.filter(|p| !p.trim().is_empty()) {
        b = b.proxy(reqwest::Proxy::all(p.trim()).map_err(|e| EngineError::Other(e.to_string()))?);
    }
    Ok(b.build()?)
}
