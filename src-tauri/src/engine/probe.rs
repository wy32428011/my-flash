use std::path::Path;
use std::time::Duration;

use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_RANGES, AUTHORIZATION, CONTENT_DISPOSITION,
    CONTENT_LENGTH, CONTENT_RANGE, COOKIE, ETAG, LAST_MODIFIED, LOCATION, RANGE, REFERER,
    USER_AGENT,
};
use reqwest::{redirect, Client, Method, Response};
use serde::{Deserialize, Serialize};

use super::category::{self, Category};
use super::error::{EngineError, Result};
use super::filename;
use super::links;

const MAX_REDIRECTS: usize = 10;
const MAX_RETRY_AFTER_SECS: u64 = 30;

/// 可选请求头上下文。`cookie` 与 `authorization` 在 `Debug` 输出中强制脱敏，且仅同源发送。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpHeaders {
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookie: Option<String>,
    pub authorization: Option<String>,
}

impl std::fmt::Debug for HttpHeaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpHeaders")
            .field("referer", &self.referer)
            .field("user_agent", &self.user_agent)
            .field("cookie", &self.cookie.as_ref().map(|_| "***"))
            .field("authorization", &self.authorization.as_ref().map(|_| "***"))
            .finish()
    }
}

impl HttpHeaders {
    pub fn has_sensitive(&self) -> bool {
        self.cookie.as_deref().is_some_and(|s| !s.trim().is_empty())
            || self
                .authorization
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    /// 附加请求头：仅当 `target_url` 与 `origin_url` 同 scheme+host+port 且未发生
    /// `https -> http` 降级时，才附加 `Cookie` 和 `Authorization`。
    pub fn apply_to_request(
        &self,
        mut req: reqwest::RequestBuilder,
        target_url: &url::Url,
        origin_url: &url::Url,
    ) -> reqwest::RequestBuilder {
        let downgrade = origin_url.scheme().eq_ignore_ascii_case("https")
            && target_url.scheme().eq_ignore_ascii_case("http");
        if !downgrade && same_origin(origin_url, target_url) {
            if let Some(cookie) = self
                .cookie
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Ok(val) = HeaderValue::from_str(cookie) {
                    req = req.header(COOKIE, val);
                }
            }
            if let Some(auth) = self
                .authorization
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Ok(val) = HeaderValue::from_str(auth) {
                    req = req.header(AUTHORIZATION, val);
                }
            }
        }
        if let Some(referer) = self
            .referer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(val) = HeaderValue::from_str(referer) {
                req = req.header(REFERER, val);
            }
        }
        if let Some(ua) = self
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(val) = HeaderValue::from_str(ua) {
                req = req.header(USER_AGENT, val);
            }
        }
        req
    }
}

pub fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    if !a.scheme().eq_ignore_ascii_case(b.scheme()) {
        return false;
    }
    let host_a = a.host_str().map(|h| h.trim_end_matches('.'));
    let host_b = b.host_str().map(|h| h.trim_end_matches('.'));
    match (host_a, host_b) {
        (Some(ha), Some(hb)) if ha.eq_ignore_ascii_case(hb) => {
            a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    /// 规范化后的原始稳定链接（不替换为临时 CDN 签名链接）
    pub url: String,
    /// 跟随重定向后的最终地址
    pub resolved_url: String,
    pub size: Option<u64>,
    pub accept_ranges: bool,
    pub etag: Option<String>,
    pub linked_etag: Option<String>,
    pub last_modified: Option<String>,
    pub file_name: String,
    #[serde(rename = "isHuggingFace")]
    pub is_huggingface: bool,
    pub category: Category,
    pub is_stream: bool,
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

fn header_str(h: &HeaderMap, name: HeaderName) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn content_length(h: &HeaderMap) -> Option<u64> {
    header_str(h, CONTENT_LENGTH).and_then(|v| v.trim().parse().ok())
}

fn linked_size(h: &HeaderMap) -> Option<u64> {
    header_str(h, HeaderName::from_static("x-linked-size")).and_then(|v| v.trim().parse().ok())
}

/// 提取 `X-Linked-Etag`，剥离引号；若为 64 位 hex 则统一为小写以便 SHA-256 校验提示。
fn parse_linked_etag(h: &HeaderMap) -> Option<String> {
    let raw = header_str(h, HeaderName::from_static("x-linked-etag"))?;
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        Some(trimmed.to_string())
    }
}

/// 解析 `Retry-After` 响应头（仅支持纯整数秒数，上限 30s）。
pub(crate) fn parse_retry_after(h: &HeaderMap) -> Option<u64> {
    header_str(h, reqwest::header::RETRY_AFTER)
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|secs| secs.min(MAX_RETRY_AFTER_SECS))
}

fn bytes_accepted(h: &HeaderMap) -> bool {
    header_str(h, ACCEPT_RANGES)
        .map(|v| v.to_ascii_lowercase().contains("bytes"))
        .unwrap_or(false)
}

fn name_from(h: &HeaderMap, stable_url: &url::Url, final_url: &url::Url, is_hf: bool) -> String {
    let from_cd =
        header_str(h, CONTENT_DISPOSITION).and_then(|v| filename::from_content_disposition(&v));
    let raw = from_cd
        .or_else(|| {
            if is_hf {
                filename::from_url(stable_url).or_else(|| filename::from_url(final_url))
            } else {
                filename::from_url(final_url).or_else(|| filename::from_url(stable_url))
            }
        })
        .unwrap_or_default();
    filename::sanitize(&raw)
}

fn classify_probed(file_name: &str, is_hf: bool, is_stream: bool) -> Category {
    if is_stream {
        return Category::Video;
    }
    if is_hf
        && Path::new(file_name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("bin"))
    {
        return Category::Model;
    }
    category::classify(file_name)
}

pub(crate) struct RedirectOutcome {
    pub resp: Response,
    pub linked_etag: Option<String>,
    pub linked_size: Option<u64>,
    pub etag: Option<String>,
}

fn is_redirect_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

fn is_redirect_security_error(err: &EngineError) -> bool {
    matches!(err, EngineError::InvalidUrl(_))
        || matches!(err, EngineError::Other(msg) if msg.contains("重定向"))
}

/// 手动安全跟踪重定向（上限 10 跳）：
/// - 阻止非 http/https 与 `https -> http` 降级重定向
/// - 跨 origin 时剥离 `Cookie` 与 `Authorization`
/// - 沿跳转链保留 HuggingFace `X-Linked-Etag`、`X-Linked-Size` 等元信息
pub(crate) async fn send_with_safe_redirects(
    client: &Client,
    method: Method,
    start_url: &url::Url,
    origin_url: &url::Url,
    headers: &HttpHeaders,
    range: Option<&str>,
) -> Result<RedirectOutcome> {
    let mut current = start_url.clone();
    let mut hop_linked_etag: Option<String> = None;
    let mut hop_linked_size: Option<u64> = None;
    let mut hop_etag: Option<String> = None;

    for hop in 0..=MAX_REDIRECTS {
        let mut req = client.request(method.clone(), current.clone());
        req = headers.apply_to_request(req, &current, origin_url);
        if let Some(r) = range {
            req = req.header(RANGE, r);
        }
        let resp = req.send().await?;
        let status = resp.status();
        let h = resp.headers();

        if let Some(v) = parse_linked_etag(h) {
            hop_linked_etag = Some(v);
        }
        if let Some(v) = linked_size(h) {
            hop_linked_size = Some(v);
        }
        if let Some(v) = header_str(h, ETAG) {
            hop_etag = Some(v);
        }

        if is_redirect_status(status) {
            if hop >= MAX_REDIRECTS {
                return Err(EngineError::Other("重定向次数过多".into()));
            }
            let Some(loc) = header_str(h, LOCATION) else {
                return Ok(RedirectOutcome {
                    resp,
                    linked_etag: hop_linked_etag,
                    linked_size: hop_linked_size,
                    etag: hop_etag,
                });
            };
            let next = current
                .join(loc.trim())
                .map_err(|_| EngineError::InvalidUrl(loc.clone()))?;
            match next.scheme() {
                "http" | "https" => {}
                _ => return Err(EngineError::InvalidUrl(next.to_string())),
            }
            if (current.scheme().eq_ignore_ascii_case("https")
                || origin_url.scheme().eq_ignore_ascii_case("https"))
                && next.scheme().eq_ignore_ascii_case("http")
            {
                return Err(EngineError::Other(
                    "拒绝不安全的 HTTPS 到 HTTP 降级重定向".into(),
                ));
            }
            current = next;
            continue;
        }

        return Ok(RedirectOutcome {
            resp,
            linked_etag: hop_linked_etag,
            linked_size: hop_linked_size,
            etag: hop_etag,
        });
    }

    Err(EngineError::Other("重定向次数过多".into()))
}

/// 先 HEAD，信息不全时回退为 `Range: bytes=0-0` 的 GET。
pub async fn probe_with_headers(
    client: &Client,
    raw_url: &str,
    headers: &HttpHeaders,
    hf_mirror: &str,
) -> Result<Probe> {
    let normalized = links::normalize_hf_url(raw_url);
    let stable_url = validate_url(&normalized)?;
    let is_hf = links::is_huggingface_url(stable_url.as_str());
    let is_stream = links::is_stream_url(stable_url.as_str());
    let mirrored = links::rewrite_hf_mirror(stable_url.as_str(), hf_mirror);
    let request_url = validate_url(&mirrored)?;

    match send_with_safe_redirects(
        client,
        Method::HEAD,
        &request_url,
        &stable_url,
        headers,
        None,
    )
    .await
    {
        Ok(out) => {
            let status = out.resp.status();
            if status.as_u16() == 429 {
                return Err(EngineError::RateLimited {
                    retry_after_secs: parse_retry_after(out.resp.headers()),
                });
            }
            if status.is_success() {
                let h = out.resp.headers();
                let size = content_length(h).or(out.linked_size);
                if size.is_some() && bytes_accepted(h) {
                    let final_url = out.resp.url();
                    let file_name = name_from(h, &stable_url, final_url, is_hf);
                    let category = classify_probed(&file_name, is_hf, is_stream);
                    return Ok(Probe {
                        url: stable_url.to_string(),
                        resolved_url: final_url.to_string(),
                        size,
                        accept_ranges: true,
                        etag: header_str(h, ETAG).or(out.etag),
                        linked_etag: parse_linked_etag(h).or(out.linked_etag),
                        last_modified: header_str(h, LAST_MODIFIED),
                        file_name,
                        is_huggingface: is_hf,
                        category,
                        is_stream,
                    });
                }
            }
        }
        Err(e) if is_redirect_security_error(&e) => return Err(e),
        Err(_) => {}
    }

    let out = send_with_safe_redirects(
        client,
        Method::GET,
        &request_url,
        &stable_url,
        headers,
        Some("bytes=0-0"),
    )
    .await?;
    let status = out.resp.status();
    if status.as_u16() == 429 || status.as_u16() == 503 {
        return Err(EngineError::RateLimited {
            retry_after_secs: parse_retry_after(out.resp.headers()),
        });
    }
    if !status.is_success() {
        return Err(EngineError::Status(status.as_u16()));
    }
    let h = out.resp.headers();
    let (size, accept_ranges) = if status.as_u16() == 206 {
        let total = header_str(h, CONTENT_RANGE)
            .and_then(|v| v.rsplit('/').next().map(str::to_string))
            .and_then(|v| v.trim().parse::<u64>().ok())
            .or(out.linked_size);
        (total, total.is_some())
    } else {
        (content_length(h).or(out.linked_size), false)
    };
    let final_url = out.resp.url();
    let file_name = name_from(h, &stable_url, final_url, is_hf);
    let category = classify_probed(&file_name, is_hf, is_stream);
    // 不读取响应体,直接丢弃连接
    Ok(Probe {
        url: stable_url.to_string(),
        resolved_url: final_url.to_string(),
        size,
        accept_ranges,
        etag: header_str(h, ETAG).or(out.etag),
        linked_etag: parse_linked_etag(h).or(out.linked_etag),
        last_modified: header_str(h, LAST_MODIFIED),
        file_name,
        is_huggingface: is_hf,
        category,
        is_stream,
    })
}

/// 先 HEAD,信息不全时回退为 `Range: bytes=0-0` 的 GET。
pub async fn probe(client: &Client, raw_url: &str) -> Result<Probe> {
    probe_with_headers(client, raw_url, &HttpHeaders::default(), "").await
}

fn client_builder(proxy: Option<&str>) -> Result<reqwest::ClientBuilder> {
    let mut b = Client::builder()
        .user_agent(concat!("my-flash/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        // 多线程下载要求每段一条独立 TCP 连接,HTTP/2 会把它们复用到一条连接上
        .http1_only()
        .pool_max_idle_per_host(128)
        .tcp_keepalive(Some(Duration::from_secs(30)))
        .tcp_nodelay(true);
    if let Some(p) = proxy.filter(|p| !p.trim().is_empty()) {
        b = b.proxy(reqwest::Proxy::all(p.trim()).map_err(|e| EngineError::Other(e.to_string()))?);
    }
    Ok(b)
}

pub fn build_client(proxy: Option<&str>) -> Result<Client> {
    let policy = redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("重定向次数过多");
        }
        let next = attempt.url();
        match next.scheme() {
            "http" | "https" => {}
            _ => return attempt.error("不支持的重定向协议"),
        }
        if attempt
            .previous()
            .iter()
            .any(|p| p.scheme().eq_ignore_ascii_case("https"))
            && next.scheme().eq_ignore_ascii_case("http")
        {
            return attempt.error("拒绝不安全的 HTTPS 到 HTTP 降级重定向");
        }
        attempt.follow()
    });
    Ok(client_builder(proxy)?.redirect(policy).build()?)
}

/// 构建不自动跟随重定向的客户端，配合 `send_with_safe_redirects` 确保敏感头不跨主机泄露。
pub fn build_no_redirect_client(proxy: Option<&str>) -> Result<Client> {
    Ok(client_builder(proxy)?
        .redirect(redirect::Policy::none())
        .build()?)
}
