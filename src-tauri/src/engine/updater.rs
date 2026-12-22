//! GitHub Releases 直接更新引擎:版本比较、平台安装包选择、下载与 SHA-256 校验。
//! 本模块不依赖 `tauri`。

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use super::error::{EngineError, Result};
use super::filename;

pub const GITHUB_REPO: &str = "wy32428011/my-flash";
pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const GITHUB_API_VERSION_HEADER: &str = "X-GitHub-Api-Version";
const GITHUB_API_VERSION: &str = "2022-11-28";
const MAX_API_BODY_BYTES: usize = 2 * 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);
const SPEED_WINDOW: Duration = Duration::from_secs(2);
const SKIP_EXTS: [&str; 5] = [".sig", ".json", ".txt", ".sha256", ".blockmap"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_name: String,
    pub release_notes: String,
    pub published_at: Option<String>,
    pub html_url: String,
    pub asset: Option<UpdateAsset>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UpdateStage {
    Downloading,
    Verifying,
    Ready,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub version: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed: u64,
    pub stage: UpdateStage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedUpdate {
    pub version: String,
    pub file_name: String,
    pub size: u64,
    pub sha256_verified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsKind {
    Windows,
    Macos,
    Linux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchKind {
    X64,
    Arm64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPkgKind {
    AppImage,
    Deb,
    Rpm,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetPlatform {
    pub os: OsKind,
    pub arch: ArchKind,
    pub linux_pkg: LinuxPkgKind,
}

impl TargetPlatform {
    pub fn current() -> Self {
        let os = if cfg!(target_os = "windows") {
            OsKind::Windows
        } else if cfg!(target_os = "macos") {
            OsKind::Macos
        } else {
            OsKind::Linux
        };
        let arch = if cfg!(target_arch = "aarch64") {
            ArchKind::Arm64
        } else {
            ArchKind::X64
        };
        let linux_pkg = if matches!(os, OsKind::Linux) {
            detect_linux_pkg()
        } else {
            LinuxPkgKind::Other
        };
        Self {
            os,
            arch,
            linux_pkg,
        }
    }
}

fn detect_linux_pkg() -> LinuxPkgKind {
    if std::env::var_os("APPIMAGE").is_some_and(|p| !p.is_empty()) {
        LinuxPkgKind::AppImage
    } else if Path::new("/usr/bin/dpkg").exists() {
        LinuxPkgKind::Deb
    } else if Path::new("/usr/bin/rpm").exists() {
        LinuxPkgKind::Rpm
    } else {
        LinuxPkgKind::Other
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdent {
    Numeric(String),
    AlphaNum(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreIdent::Numeric(a), PreIdent::Numeric(b)) => {
                let a = a.trim_start_matches('0');
                let b = b.trim_start_matches('0');
                a.len().cmp(&b.len()).then_with(|| a.cmp(b))
            }
            (PreIdent::Numeric(_), PreIdent::AlphaNum(_)) => Ordering::Less,
            (PreIdent::AlphaNum(_), PreIdent::Numeric(_)) => Ordering::Greater,
            (PreIdent::AlphaNum(a), PreIdent::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// 精简 SemVer(支持可选 `v`/`V` 前缀、`major.minor.patch`、`-prerelease`、`+build`)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<Vec<PreIdent>>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
        let without_build = match s.split_once('+') {
            Some((core, build)) => {
                if build.is_empty()
                    || !build
                        .split('.')
                        .all(|p| !p.is_empty() && p.bytes().all(is_ident_byte))
                {
                    return None;
                }
                core
            }
            None => s,
        };
        let (core, pre_raw) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_u64_digits(parts.next()?)?;
        let minor = parse_u64_digits(parts.next()?)?;
        let patch = parse_u64_digits(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        let prerelease = match pre_raw {
            None => None,
            Some(p) => {
                if p.is_empty() {
                    return None;
                }
                let mut idents = Vec::new();
                for seg in p.split('.') {
                    if seg.is_empty() || !seg.bytes().all(is_ident_byte) {
                        return None;
                    }
                    if seg.bytes().all(|b| b.is_ascii_digit()) {
                        idents.push(PreIdent::Numeric(seg.to_string()));
                    } else {
                        idents.push(PreIdent::AlphaNum(seg.to_string()));
                    }
                }
                Some(idents)
            }
        };
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn parse_u64_digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

/// 解析 GitHub Releases API 返回的 `digest` 字段(`"sha256:<64 hex>"`)。
pub fn parse_sha256_digest(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let prefix = raw.get(..7)?;
    if !prefix.eq_ignore_ascii_case("sha256:") {
        return None;
    }
    let hex = &raw[7..];
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

fn asset_score(name: &str, platform: TargetPlatform) -> Option<u32> {
    let n = name.to_ascii_lowercase();
    if SKIP_EXTS.iter().any(|ext| n.ends_with(ext)) {
        return None;
    }
    let is_x64 = n.contains("x64") || n.contains("x86_64") || n.contains("amd64");
    let is_arm64 = n.contains("arm64") || n.contains("aarch64");
    let is_universal = n.contains("universal");
    let arch_matches = match platform.arch {
        ArchKind::X64 => is_x64 && !is_arm64,
        ArchKind::Arm64 => is_arm64 && !is_x64,
    };

    match platform.os {
        OsKind::Windows => {
            if !arch_matches {
                return None;
            }
            if n.ends_with("-setup.exe") {
                Some(300)
            } else if n.ends_with(".exe") {
                Some(200)
            } else if n.ends_with(".msi") {
                Some(100)
            } else {
                None
            }
        }
        OsKind::Macos => {
            if !n.ends_with(".dmg") {
                return None;
            }
            if arch_matches {
                Some(200)
            } else if is_universal {
                Some(100)
            } else {
                None
            }
        }
        OsKind::Linux => {
            if !arch_matches {
                return None;
            }
            let (p_appimage, p_deb, p_rpm) = match platform.linux_pkg {
                LinuxPkgKind::AppImage | LinuxPkgKind::Other => (300, 200, 100),
                LinuxPkgKind::Deb => (200, 300, 100),
                LinuxPkgKind::Rpm => (200, 100, 300),
            };
            if n.ends_with(".appimage") {
                Some(p_appimage)
            } else if n.ends_with(".deb") {
                Some(p_deb)
            } else if n.ends_with(".rpm") {
                Some(p_rpm)
            } else {
                None
            }
        }
    }
}

/// 根据目标平台从 GitHub Release 资源列表中挑选最合适的安装包。
pub fn select_asset(assets: &[UpdateAsset], platform: TargetPlatform) -> Option<UpdateAsset> {
    let mut best: Option<(u32, &UpdateAsset)> = None;
    for asset in assets {
        let Some(score) = asset_score(&asset.name, platform) else {
            continue;
        };
        if best.is_none_or(|(best_score, _)| score > best_score) {
            best = Some((score, asset));
        }
    }
    best.map(|(_, a)| a.clone())
}

fn has_raw_path_traversal(raw: &str) -> bool {
    let Some((_, rest)) = raw.split_once("://") else {
        return true;
    };
    let after_authority = match rest.find('/') {
        Some(idx) => &rest[idx..],
        None => "",
    };
    let raw_path = after_authority
        .split(['?', '#'])
        .next()
        .unwrap_or(after_authority);
    let lower = raw_path.to_ascii_lowercase();
    if lower.contains('\\')
        || lower.contains("%5c")
        || lower.contains("%2e")
        || lower.contains("%2f")
    {
        return true;
    }
    raw_path.split('/').any(|seg| seg == "..")
}

/// 严格校验外部打开链接,仅允许 `https://github.com/wy32428011/my-flash/...`。
pub fn validate_github_repo_url(raw: &str) -> Result<url::Url> {
    let trimmed = raw.trim();
    if has_raw_path_traversal(trimmed) {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| EngineError::InvalidUrl(raw.to_string()))?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    if !parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
    {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    let Some(mut segs) = parsed.path_segments() else {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    };
    let (Some(owner), Some(repo)) = (segs.next(), segs.next()) else {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    };
    let (expected_owner, expected_repo) = GITHUB_REPO.split_once('/').unwrap_or(("", ""));
    if !owner.eq_ignore_ascii_case(expected_owner) || !repo.eq_ignore_ascii_case(expected_repo) {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    Ok(parsed)
}

fn is_allowed_download_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h.is_empty() || h.starts_with('.') || h.ends_with('.') || h.contains("..") {
        return false;
    }
    h == "github.com" || h.ends_with(".github.com") || h.ends_with(".githubusercontent.com")
}

/// 校验更新包下载地址(含重定向后的最终地址)。
pub fn validate_download_url(raw: &str, allow_insecure_http: bool) -> Result<url::Url> {
    let parsed =
        url::Url::parse(raw.trim()).map_err(|_| EngineError::InvalidUrl(raw.to_string()))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    if allow_insecure_http {
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(EngineError::InvalidUrl(raw.to_string()));
        }
        return Ok(parsed);
    }
    if parsed.scheme() != "https" || parsed.port().is_some() {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    if !parsed.host_str().is_some_and(is_allowed_download_host) {
        return Err(EngineError::InvalidUrl(raw.to_string()));
    }
    Ok(parsed)
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug)]
struct ReadyPackage {
    info: DownloadedUpdate,
    path: PathBuf,
    expected_sha256: Option<String>,
}

struct UpdaterState {
    latest: Option<UpdateCheckResult>,
    next_id: u64,
    active_cancel: Option<(u64, CancellationToken)>,
    ready: Option<ReadyPackage>,
}

struct ActiveDownloadGuard<'a> {
    updater: &'a Updater,
    id: u64,
}

impl Drop for ActiveDownloadGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.updater.state.lock() {
            if st
                .active_cancel
                .as_ref()
                .is_some_and(|(active_id, _)| *active_id == self.id)
            {
                st.active_cancel = None;
            }
        }
    }
}

pub struct Updater {
    updates_dir: PathBuf,
    api_base: String,
    repo: String,
    current_version: String,
    allow_insecure_http: bool,
    state: Mutex<UpdaterState>,
}

impl Updater {
    pub fn new(updates_dir: PathBuf) -> Self {
        Self {
            updates_dir,
            api_base: GITHUB_API_BASE.to_string(),
            repo: GITHUB_REPO.to_string(),
            current_version: CURRENT_VERSION.to_string(),
            allow_insecure_http: false,
            state: Mutex::new(UpdaterState {
                latest: None,
                next_id: 0,
                active_cancel: None,
                ready: None,
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        updates_dir: PathBuf,
        api_base: String,
        repo: String,
        current_version: String,
        allow_insecure_http: bool,
    ) -> Self {
        Self {
            updates_dir,
            api_base,
            repo,
            current_version,
            allow_insecure_http,
            state: Mutex::new(UpdaterState {
                latest: None,
                next_id: 0,
                active_cancel: None,
                ready: None,
            }),
        }
    }

    /// 检查 GitHub Releases 最新正式版本并缓存结果。
    pub async fn check(
        &self,
        client: &Client,
        platform: TargetPlatform,
    ) -> Result<UpdateCheckResult> {
        let api_url = format!(
            "{}/repos/{}/releases/latest",
            self.api_base.trim_end_matches('/'),
            self.repo
        );
        if !self.allow_insecure_http {
            validate_download_url(&api_url, false)?;
        }
        let resp = client
            .get(&api_url)
            .header(ACCEPT, "application/vnd.github+json")
            .header(GITHUB_API_VERSION_HEADER, GITHUB_API_VERSION)
            .header(USER_AGENT, format!("my-flash/{}", self.current_version))
            .send()
            .await?;

        let status = resp.status();
        match status.as_u16() {
            404 => return Err(EngineError::Other("仓库暂无已发布版本".into())),
            403 | 429 => {
                return Err(EngineError::Other(
                    "GitHub API 请求受限，请稍后重试或检查代理设置".into(),
                ));
            }
            code if !status.is_success() => return Err(EngineError::Status(code)),
            _ => {}
        }

        if resp
            .content_length()
            .is_some_and(|len| len > MAX_API_BODY_BYTES as u64)
        {
            return Err(EngineError::Other("更新信息响应过大".into()));
        }

        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if body.len().saturating_add(chunk.len()) > MAX_API_BODY_BYTES {
                return Err(EngineError::Other("更新信息响应过大".into()));
            }
            body.extend_from_slice(&chunk);
        }

        let release: GhRelease = serde_json::from_slice(&body)
            .map_err(|e| EngineError::Other(format!("解析更新信息失败: {e}")))?;

        let current_ver = SemVer::parse(&self.current_version).ok_or_else(|| {
            EngineError::Other(format!("无效的当前版本: {}", self.current_version))
        })?;
        let latest_ver = SemVer::parse(&release.tag_name)
            .ok_or_else(|| EngineError::Other(format!("无法解析最新版本: {}", release.tag_name)))?;

        let has_update = !(release.draft || release.prerelease) && latest_ver > current_ver;
        let assets: Vec<UpdateAsset> = release
            .assets
            .into_iter()
            .map(|a| UpdateAsset {
                name: a.name,
                download_url: a.browser_download_url,
                size: a.size,
                sha256: parse_sha256_digest(a.digest.as_deref()),
            })
            .collect();
        let asset = if has_update {
            select_asset(&assets, platform)
        } else {
            None
        };

        let result = UpdateCheckResult {
            current_version: self
                .current_version
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string(),
            latest_version: release
                .tag_name
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string(),
            has_update,
            release_name: release
                .name
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| release.tag_name.clone()),
            release_notes: release.body.unwrap_or_default(),
            published_at: release.published_at.filter(|s| !s.trim().is_empty()),
            html_url: if release.html_url.trim().is_empty() {
                format!("https://github.com/{}/releases", self.repo)
            } else {
                release.html_url
            },
            asset,
        };

        if let Ok(mut st) = self.state.lock() {
            if !result.has_update
                || st
                    .ready
                    .as_ref()
                    .is_some_and(|r| r.info.version != result.latest_version)
            {
                st.ready = None;
            }
            st.latest = Some(result.clone());
        }
        Ok(result)
    }

    /// 下载已检查到的最新安装包并做大小与 SHA-256 校验。
    pub async fn download<F>(&self, client: &Client, on_progress: F) -> Result<DownloadedUpdate>
    where
        F: Fn(UpdateProgress) + Send + Sync,
    {
        let (latest_version, asset) = {
            let st = self
                .state
                .lock()
                .map_err(|_| EngineError::Other("更新状态锁异常".into()))?;
            let latest = st
                .latest
                .as_ref()
                .ok_or_else(|| EngineError::Other("请先检查更新".into()))?;
            if !latest.has_update {
                return Err(EngineError::Other("当前已是最新版本".into()));
            }
            let asset = latest
                .asset
                .clone()
                .ok_or_else(|| EngineError::Other("未找到适用于当前平台的安装包".into()))?;
            (latest.latest_version.clone(), asset)
        };

        let version_dir = filename::sanitize(&latest_version);
        let file_name = filename::sanitize(&asset.name);
        let version_path = self.updates_dir.join(&version_dir);
        let final_path = version_path.join(&file_name);

        let cached = {
            let st = self
                .state
                .lock()
                .map_err(|_| EngineError::Other("更新状态锁异常".into()))?;
            st.ready
                .as_ref()
                .filter(|r| {
                    r.info.version == latest_version
                        && r.info.file_name == file_name
                        && r.path == final_path
                        && r.expected_sha256 == asset.sha256
                        && (asset.size == 0 || r.info.size == asset.size)
                })
                .map(|r| (r.info.clone(), r.path.clone(), r.expected_sha256.clone()))
        };

        if let Some((info, path, expected_sha256)) = cached {
            if verify_cached_file(&path, info.size, expected_sha256.as_deref()).await {
                on_progress(UpdateProgress {
                    version: info.version.clone(),
                    downloaded: info.size,
                    total: Some(info.size),
                    speed: 0,
                    stage: UpdateStage::Ready,
                });
                return Ok(info);
            }
            if let Ok(mut st) = self.state.lock() {
                if st.ready.as_ref().is_some_and(|r| r.path == path) {
                    st.ready = None;
                }
            }
        }

        let (id, cancel) = {
            let mut st = self
                .state
                .lock()
                .map_err(|_| EngineError::Other("更新状态锁异常".into()))?;
            if st.active_cancel.is_some() {
                return Err(EngineError::Other("更新正在下载中".into()));
            }
            let token = CancellationToken::new();
            st.next_id = st.next_id.wrapping_add(1);
            let id = st.next_id;
            st.active_cancel = Some((id, token.clone()));
            (id, token)
        };
        let _guard = ActiveDownloadGuard { updater: self, id };

        let download_url = validate_download_url(&asset.download_url, self.allow_insecure_http)?;

        tokio::fs::create_dir_all(&version_path).await?;
        cleanup_old_versions(&self.updates_dir, &version_dir).await;

        let part_path = version_path.join(format!("{file_name}.part"));
        let res = async {
            let resp = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(EngineError::Other("已取消下载更新".into()));
                }
                r = client
                    .get(download_url)
                    .header(USER_AGENT, format!("my-flash/{}", self.current_version))
                    .send() => r?,
            };
            let status = resp.status();
            if !status.is_success() {
                return Err(EngineError::Status(status.as_u16()));
            }
            validate_download_url(resp.url().as_str(), self.allow_insecure_http)?;

            let total = if asset.size > 0 {
                Some(asset.size)
            } else {
                resp.content_length()
            };
            on_progress(UpdateProgress {
                version: latest_version.clone(),
                downloaded: 0,
                total,
                speed: 0,
                stage: UpdateStage::Downloading,
            });

            let mut file = tokio::fs::File::create(&part_path).await?;
            let mut hasher = Sha256::new();
            let mut stream = resp.bytes_stream();
            let mut downloaded: u64 = 0;
            let started = Instant::now();
            let mut last_emit = started;
            let mut samples: VecDeque<(Instant, u64)> = VecDeque::new();

            loop {
                let next = tokio::select! {
                    _ = cancel.cancelled() => {
                        return Err(EngineError::Other("已取消下载更新".into()));
                    }
                    item = stream.next() => item,
                };
                match next {
                    Some(Ok(chunk)) => {
                        file.write_all(&chunk).await?;
                        hasher.update(&chunk);
                        let n = chunk.len() as u64;
                        downloaded = downloaded.saturating_add(n);
                        let now = Instant::now();
                        samples.push_back((now, n));
                        while samples
                            .front()
                            .is_some_and(|(t, _)| now.saturating_duration_since(*t) > SPEED_WINDOW)
                        {
                            samples.pop_front();
                        }
                        if now.saturating_duration_since(last_emit) >= PROGRESS_INTERVAL {
                            let speed = calc_speed(&samples, started, now);
                            on_progress(UpdateProgress {
                                version: latest_version.clone(),
                                downloaded,
                                total,
                                speed,
                                stage: UpdateStage::Downloading,
                            });
                            last_emit = now;
                        }
                    }
                    Some(Err(e)) => return Err(EngineError::Http(e)),
                    None => break,
                }
            }

            file.flush().await?;
            file.sync_all().await?;
            drop(file);

            if cancel.is_cancelled() {
                return Err(EngineError::Other("已取消下载更新".into()));
            }

            on_progress(UpdateProgress {
                version: latest_version.clone(),
                downloaded,
                total: total.or(Some(downloaded)),
                speed: 0,
                stage: UpdateStage::Verifying,
            });

            if asset.size > 0 && downloaded != asset.size {
                return Err(EngineError::SizeMismatch {
                    expected: asset.size,
                    actual: downloaded,
                });
            }

            let sha256_verified = if let Some(expected) = asset.sha256.as_deref() {
                let actual = bytes_to_hex(&hasher.finalize());
                if actual != expected {
                    return Err(EngineError::Other("安装包校验失败(SHA-256 不匹配)".into()));
                }
                true
            } else {
                false
            };

            if cancel.is_cancelled() {
                return Err(EngineError::Other("已取消下载更新".into()));
            }

            tokio::fs::rename(&part_path, &final_path).await?;

            let info = DownloadedUpdate {
                version: latest_version.clone(),
                file_name: file_name.clone(),
                size: downloaded,
                sha256_verified,
            };
            Ok(info)
        }
        .await;

        let info = match res {
            Ok(info) => info,
            Err(err) => {
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(err);
            }
        };

        if let Ok(mut st) = self.state.lock() {
            st.ready = Some(ReadyPackage {
                info: info.clone(),
                path: final_path,
                expected_sha256: asset.sha256,
            });
        }
        on_progress(UpdateProgress {
            version: info.version.clone(),
            downloaded: info.size,
            total: Some(info.size),
            speed: 0,
            stage: UpdateStage::Ready,
        });
        Ok(info)
    }

    pub fn cancel_download(&self) -> bool {
        let Ok(st) = self.state.lock() else {
            return false;
        };
        if let Some((_, token)) = &st.active_cancel {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// 返回已校验完成的更新包元信息及磁盘路径(确保位于 `updates_dir` 内)。
    pub fn ready_package_path(&self) -> Result<(DownloadedUpdate, PathBuf)> {
        let (info, path) = {
            let st = self
                .state
                .lock()
                .map_err(|_| EngineError::Other("更新状态锁异常".into()))?;
            let ready = st
                .ready
                .as_ref()
                .ok_or_else(|| EngineError::Other("没有已下载完成的更新包".into()))?;
            (ready.info.clone(), ready.path.clone())
        };
        let canon_dir = std::fs::canonicalize(&self.updates_dir)?;
        let canon_path = std::fs::canonicalize(&path)?;
        if !canon_path.starts_with(&canon_dir) || !canon_path.is_file() {
            return Err(EngineError::Other("更新包路径无效或文件不存在".into()));
        }
        let meta = std::fs::metadata(&canon_path)?;
        if meta.len() != info.size {
            return Err(EngineError::SizeMismatch {
                expected: info.size,
                actual: meta.len(),
            });
        }
        Ok((info, canon_path))
    }
}

async fn verify_cached_file(
    path: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
) -> bool {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    if !meta.is_file() || meta.len() != expected_size {
        return false;
    }
    let Some(expected) = expected_sha256.map(str::to_string) else {
        return true;
    };
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let Ok(mut f) = std::fs::File::open(path) else {
            return false;
        };
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => hasher.update(&buf[..n]),
                Err(_) => return false,
            }
        }
        bytes_to_hex(&hasher.finalize()) == expected
    })
    .await
    .unwrap_or(false)
}

async fn cleanup_old_versions(updates_dir: &Path, keep_dir_name: &str) {
    let Ok(mut entries) = tokio::fs::read_dir(updates_dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry.file_name().to_string_lossy() == keep_dir_name {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = tokio::fs::symlink_metadata(&path).await {
            if meta.is_dir() {
                let _ = tokio::fs::remove_dir_all(&path).await;
            } else {
                let _ = tokio::fs::remove_file(&path).await;
            }
        }
    }
}

fn calc_speed(samples: &VecDeque<(Instant, u64)>, started: Instant, now: Instant) -> u64 {
    let Some((first_ts, _)) = samples.front() else {
        return 0;
    };
    let bytes: u64 = samples.iter().map(|(_, n)| *n).sum();
    let window_start = if now.saturating_duration_since(started) < SPEED_WINDOW {
        started
    } else {
        *first_ts
    };
    let secs = now.saturating_duration_since(window_start).as_secs_f64();
    if secs <= 0.001 {
        0
    } else {
        (bytes as f64 / secs) as u64
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{header, StatusCode};
    use axum::response::Response;
    use axum::routing::get;
    use axum::Router;
    use tokio::sync::Notify;

    fn test_client() -> Client {
        Client::builder().no_proxy().build().unwrap()
    }

    fn sha256_hex(data: &[u8]) -> String {
        bytes_to_hex(&Sha256::digest(data))
    }

    fn v011_assets() -> Vec<UpdateAsset> {
        let names = [
            "my-flash-0.1.1-1.x86_64.rpm",
            "my-flash_0.1.1_aarch64.dmg",
            "my-flash_0.1.1_amd64.AppImage",
            "my-flash_0.1.1_amd64.deb",
            "my-flash_0.1.1_x64-setup.exe",
            "my-flash_0.1.1_x64.dmg",
            "my-flash_0.1.1_x64_en-US.msi",
            "my-flash_aarch64.app.tar.gz",
            "my-flash_x64.app.tar.gz",
        ];
        names
            .into_iter()
            .map(|n| UpdateAsset {
                name: n.to_string(),
                download_url: format!(
                    "https://github.com/wy32428011/my-flash/releases/download/v0.1.1/{n}"
                ),
                size: 100,
                sha256: None,
            })
            .collect()
    }

    #[test]
    fn semver_parse_and_compare() {
        let v = |s| SemVer::parse(s).unwrap();
        assert!(v("v0.1.2") > v("0.1.1"));
        assert!(v("V1.0.0") > v("0.9.9"));
        assert_eq!(v("v0.1.1+build.123"), v("0.1.1"));
        assert!(v("0.2.0") > v("0.2.0-beta.1"));
        assert!(v("0.2.0-beta.10") > v("0.2.0-beta.2"));
        assert!(v("0.2.0-alpha.1") > v("0.2.0-1"));
        assert!(v("0.2.0-alpha.beta") > v("0.2.0-alpha"));

        assert!(SemVer::parse("").is_none());
        assert!(SemVer::parse("0.1").is_none());
        assert!(SemVer::parse("0.1.2.3").is_none());
        assert!(SemVer::parse("latest").is_none());
        assert!(SemVer::parse("0.1.2-").is_none());
        assert!(SemVer::parse("0.1.2+").is_none());
    }

    #[test]
    fn parse_sha256_digest_cases() {
        let hex = "ABCDEF0123456789".repeat(4);
        assert_eq!(
            parse_sha256_digest(Some(&format!("SHA256:{hex}"))),
            Some(hex.to_ascii_lowercase())
        );
        assert_eq!(parse_sha256_digest(Some("sha512:abc")), None);
        assert_eq!(parse_sha256_digest(Some("sha256:short")), None);
        assert_eq!(parse_sha256_digest(Some("sha256:zzzz")), None);
        assert_eq!(parse_sha256_digest(None), None);
    }

    #[test]
    fn select_asset_matches_v011_matrix() {
        let assets = v011_assets();
        let pick = |os, arch, linux_pkg| {
            select_asset(
                &assets,
                TargetPlatform {
                    os,
                    arch,
                    linux_pkg,
                },
            )
            .map(|a| a.name)
        };

        assert_eq!(
            pick(OsKind::Windows, ArchKind::X64, LinuxPkgKind::Other).as_deref(),
            Some("my-flash_0.1.1_x64-setup.exe")
        );
        assert_eq!(
            pick(OsKind::Windows, ArchKind::Arm64, LinuxPkgKind::Other),
            None
        );
        assert_eq!(
            pick(OsKind::Macos, ArchKind::Arm64, LinuxPkgKind::Other).as_deref(),
            Some("my-flash_0.1.1_aarch64.dmg")
        );
        assert_eq!(
            pick(OsKind::Macos, ArchKind::X64, LinuxPkgKind::Other).as_deref(),
            Some("my-flash_0.1.1_x64.dmg")
        );
        assert_eq!(
            pick(OsKind::Linux, ArchKind::X64, LinuxPkgKind::AppImage).as_deref(),
            Some("my-flash_0.1.1_amd64.AppImage")
        );
        assert_eq!(
            pick(OsKind::Linux, ArchKind::X64, LinuxPkgKind::Other).as_deref(),
            Some("my-flash_0.1.1_amd64.AppImage")
        );
        assert_eq!(
            pick(OsKind::Linux, ArchKind::X64, LinuxPkgKind::Deb).as_deref(),
            Some("my-flash_0.1.1_amd64.deb")
        );
        assert_eq!(
            pick(OsKind::Linux, ArchKind::X64, LinuxPkgKind::Rpm).as_deref(),
            Some("my-flash-0.1.1-1.x86_64.rpm")
        );
        assert_eq!(
            pick(OsKind::Linux, ArchKind::Arm64, LinuxPkgKind::AppImage),
            None
        );
    }

    #[test]
    fn select_asset_skips_metadata_and_prefers_universal_fallback() {
        let assets = vec![
            UpdateAsset {
                name: "my-flash_0.1.2_x64-setup.exe.sig".into(),
                download_url: "https://github.com/a".into(),
                size: 10,
                sha256: None,
            },
            UpdateAsset {
                name: "my-flash_0.1.2_x64.exe.sha256".into(),
                download_url: "https://github.com/b".into(),
                size: 10,
                sha256: None,
            },
            UpdateAsset {
                name: "my-flash_0.1.2_x64.exe".into(),
                download_url: "https://github.com/c".into(),
                size: 10,
                sha256: None,
            },
            UpdateAsset {
                name: "my-flash_0.1.2_universal.dmg".into(),
                download_url: "https://github.com/d".into(),
                size: 10,
                sha256: None,
            },
        ];
        assert_eq!(
            select_asset(
                &assets,
                TargetPlatform {
                    os: OsKind::Windows,
                    arch: ArchKind::X64,
                    linux_pkg: LinuxPkgKind::Other,
                }
            )
            .map(|a| a.name)
            .as_deref(),
            Some("my-flash_0.1.2_x64.exe")
        );
        assert_eq!(
            select_asset(
                &assets,
                TargetPlatform {
                    os: OsKind::Macos,
                    arch: ArchKind::Arm64,
                    linux_pkg: LinuxPkgKind::Other,
                }
            )
            .map(|a| a.name)
            .as_deref(),
            Some("my-flash_0.1.2_universal.dmg")
        );
    }

    #[test]
    fn url_validation_enforces_strict_allowlists() {
        assert!(validate_github_repo_url("https://github.com/wy32428011/my-flash").is_ok());
        assert!(validate_github_repo_url(
            "https://github.com/wy32428011/my-flash/releases/tag/v0.1.2"
        )
        .is_ok());
        assert!(validate_github_repo_url(
            "https://github.com/wy32428011/my-flash/releases?p=1#top"
        )
        .is_ok());

        for bad in [
            "http://github.com/wy32428011/my-flash/releases",
            "https://github.com/other/my-flash/releases",
            "https://github.com/wy32428011/my-flash-evil/releases",
            "https://github.com.evil.com/wy32428011/my-flash/releases",
            "https://user:pass@github.com/wy32428011/my-flash",
            "https://github.com:8443/wy32428011/my-flash",
            "https://github.com/wy32428011/my-flash/../other",
            "https://github.com/wy32428011/my-flash/%2e%2e/other",
            "https://github.com/wy32428011/my-flash\\foo",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_github_repo_url(bad).is_err(),
                "should reject {bad}"
            );
        }

        for ok in [
            "https://github.com/wy32428011/my-flash/releases/download/v0.1.2/app.exe",
            "https://api.github.com/repos/wy32428011/my-flash/releases/latest",
            "https://objects.githubusercontent.com/bucket/file.AppImage",
            "https://release-assets.githubusercontent.com/asset/1",
        ] {
            assert!(
                validate_download_url(ok, false).is_ok(),
                "should allow {ok}"
            );
        }
        for bad in [
            "http://github.com/wy32428011/my-flash/releases/download/v0.1.2/app.exe",
            "https://evil.com/app.exe",
            "https://github.com.evil.com/app.exe",
            "https://notgithub.com/app.exe",
            "https://user@github.com/app.exe",
            "https://github.com:8443/app.exe",
            "file:///tmp/app.exe",
        ] {
            assert!(
                validate_download_url(bad, false).is_err(),
                "should reject {bad}"
            );
        }
    }

    #[derive(Clone)]
    struct MockState {
        status: StatusCode,
        body: String,
        asset_bytes: Arc<Vec<u8>>,
        asset_hits: Arc<AtomicUsize>,
        slow_notify: Option<Arc<Notify>>,
    }

    async fn spawn_mock(state: MockState) -> String {
        let app = Router::new()
            .route(
                "/repos/wy32428011/my-flash/releases/latest",
                get(|State(s): State<MockState>| async move {
                    Response::builder()
                        .status(s.status)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(s.body))
                        .unwrap()
                }),
            )
            .route(
                "/download/app.AppImage",
                get(|State(s): State<MockState>| async move {
                    s.asset_hits.fetch_add(1, Ordering::SeqCst);
                    let data = s.asset_bytes.clone();
                    if let Some(notify) = s.slow_notify.clone() {
                        let first = data[..data.len().min(64)].to_vec();
                        let rest = data[data.len().min(64)..].to_vec();
                        let st = futures_util::stream::unfold(
                            (Some(first), Some(rest), notify),
                            |(first, rest, notify)| async move {
                                if let Some(chunk) = first {
                                    notify.notify_waiters();
                                    return Some((
                                        Ok::<_, std::io::Error>(chunk),
                                        (None, rest, notify),
                                    ));
                                }
                                let rem = rest?;
                                tokio::time::sleep(Duration::from_secs(30)).await;
                                Some((Ok(rem), (None, None, notify)))
                            },
                        );
                        return Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_LENGTH, data.len())
                            .body(Body::from_stream(st))
                            .unwrap();
                    }
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, data.len())
                        .body(Body::from(data.as_ref().clone()))
                        .unwrap()
                }),
            )
            .with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn release_json(base: &str, tag: &str, size: usize, digest: Option<&str>, pre: bool) -> String {
        let asset_url = format!("{base}/download/app.AppImage");
        serde_json::json!({
            "tag_name": tag,
            "name": format!("my-flash {tag}"),
            "body": "修复若干问题",
            "published_at": "2026-12-20T00:00:00Z",
            "html_url": format!("https://github.com/wy32428011/my-flash/releases/tag/{tag}"),
            "draft": false,
            "prerelease": pre,
            "assets": [{
                "name": "my-flash_0.1.2_amd64.AppImage",
                "browser_download_url": asset_url,
                "size": size,
                "digest": digest,
            }]
        })
        .to_string()
    }

    fn linux_x64() -> TargetPlatform {
        TargetPlatform {
            os: OsKind::Linux,
            arch: ArchKind::X64,
            linux_pkg: LinuxPkgKind::AppImage,
        }
    }

    #[tokio::test]
    async fn check_finds_newer_release_and_parses_digest() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = b"fake-appimage-payload".to_vec();
        let hex = sha256_hex(&payload);
        let hits = Arc::new(AtomicUsize::new(0));
        let base = spawn_mock(MockState {
            status: StatusCode::OK,
            body: String::new(),
            asset_bytes: Arc::new(payload.clone()),
            asset_hits: hits,
            slow_notify: None,
        })
        .await;
        let body = release_json(
            &base,
            "v0.1.2",
            payload.len(),
            Some(&format!("sha256:{hex}")),
            false,
        );
        let base2 = spawn_mock(MockState {
            status: StatusCode::OK,
            body,
            asset_bytes: Arc::new(payload),
            asset_hits: Arc::new(AtomicUsize::new(0)),
            slow_notify: None,
        })
        .await;
        let updater = Updater::for_test(
            tmp.path().to_path_buf(),
            base2,
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        let res = updater.check(&test_client(), linux_x64()).await.unwrap();
        assert!(res.has_update);
        assert_eq!(res.current_version, "0.1.1");
        assert_eq!(res.latest_version, "0.1.2");
        assert_eq!(res.release_name, "my-flash v0.1.2");
        assert_eq!(res.release_notes, "修复若干问题");
        let asset = res.asset.unwrap();
        assert_eq!(asset.sha256.as_deref(), Some(hex.as_str()));
    }

    #[tokio::test]
    async fn check_up_to_date_and_prerelease_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let base = spawn_mock(MockState {
            status: StatusCode::OK,
            body: release_json("http://127.0.0.1:1", "v0.1.1", 10, None, false),
            asset_bytes: Arc::new(vec![]),
            asset_hits: Arc::new(AtomicUsize::new(0)),
            slow_notify: None,
        })
        .await;
        let updater = Updater::for_test(
            tmp.path().to_path_buf(),
            base,
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        let res = updater.check(&test_client(), linux_x64()).await.unwrap();
        assert!(!res.has_update);
        assert!(res.asset.is_none());

        let base_pre = spawn_mock(MockState {
            status: StatusCode::OK,
            body: release_json("http://127.0.0.1:1", "v0.2.0", 10, None, true),
            asset_bytes: Arc::new(vec![]),
            asset_hits: Arc::new(AtomicUsize::new(0)),
            slow_notify: None,
        })
        .await;
        let updater_pre = Updater::for_test(
            tmp.path().to_path_buf(),
            base_pre,
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        let res_pre = updater_pre
            .check(&test_client(), linux_x64())
            .await
            .unwrap();
        assert!(!res_pre.has_update);
        assert!(res_pre.asset.is_none());
    }

    #[tokio::test]
    async fn check_handles_404_and_403_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let base_404 = spawn_mock(MockState {
            status: StatusCode::NOT_FOUND,
            body: "{}".into(),
            asset_bytes: Arc::new(vec![]),
            asset_hits: Arc::new(AtomicUsize::new(0)),
            slow_notify: None,
        })
        .await;
        let u404 = Updater::for_test(
            tmp.path().to_path_buf(),
            base_404,
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        assert_eq!(
            u404.check(&test_client(), linux_x64())
                .await
                .unwrap_err()
                .to_string(),
            "仓库暂无已发布版本"
        );

        let base_403 = spawn_mock(MockState {
            status: StatusCode::FORBIDDEN,
            body: "{}".into(),
            asset_bytes: Arc::new(vec![]),
            asset_hits: Arc::new(AtomicUsize::new(0)),
            slow_notify: None,
        })
        .await;
        let u403 = Updater::for_test(
            tmp.path().to_path_buf(),
            base_403,
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        assert_eq!(
            u403.check(&test_client(), linux_x64())
                .await
                .unwrap_err()
                .to_string(),
            "GitHub API 请求受限，请稍后重试或检查代理设置"
        );
    }

    #[tokio::test]
    async fn download_verifies_sha256_and_caches_second_call() {
        let tmp = tempfile::tempdir().unwrap();
        let old_dir = tmp.path().join("0.1.0");
        std::fs::create_dir_all(&old_dir).unwrap();
        let payload: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
        let hex = sha256_hex(&payload);
        let hits = Arc::new(AtomicUsize::new(0));
        let holder = Arc::new(Mutex::new(String::new()));
        let holder_srv = holder.clone();
        let asset_bytes = Arc::new(payload.clone());
        let hits_srv = hits.clone();

        let app = Router::new()
            .route(
                "/repos/wy32428011/my-flash/releases/latest",
                get(move || {
                    let body = holder_srv.lock().unwrap().clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(Body::from(body))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/download/app.AppImage",
                get(move || {
                    hits_srv.fetch_add(1, Ordering::SeqCst);
                    let data = asset_bytes.clone();
                    async move {
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_LENGTH, data.len())
                            .body(Body::from(data.as_ref().clone()))
                            .unwrap()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        *holder.lock().unwrap() = release_json(
            &base,
            "v0.1.2",
            payload.len(),
            Some(&format!("sha256:{hex}")),
            false,
        );

        let updater = Updater::for_test(
            tmp.path().to_path_buf(),
            base.clone(),
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        let client = test_client();
        updater.check(&client, linux_x64()).await.unwrap();

        let stages = Arc::new(Mutex::new(Vec::new()));
        let stages_cb = stages.clone();
        let info = updater
            .download(&client, move |p| {
                stages_cb.lock().unwrap().push(p.stage);
            })
            .await
            .unwrap();
        assert_eq!(info.version, "0.1.2");
        assert_eq!(info.size, payload.len() as u64);
        assert!(info.sha256_verified);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!old_dir.exists());

        let (ready_info, ready_path) = updater.ready_package_path().unwrap();
        assert_eq!(ready_info, info);
        assert_eq!(std::fs::read(&ready_path).unwrap(), payload);
        assert!(!ready_path.with_extension("AppImage.part").exists());

        let seen = stages.lock().unwrap().clone();
        assert!(seen.contains(&UpdateStage::Downloading));
        assert!(seen.contains(&UpdateStage::Verifying));
        assert_eq!(seen.last(), Some(&UpdateStage::Ready));

        // Second download hits cache without hitting the HTTP server again.
        let stages2 = Arc::new(Mutex::new(Vec::new()));
        let stages2_cb = stages2.clone();
        let info2 = updater
            .download(&client, move |p| {
                stages2_cb.lock().unwrap().push(p.stage);
            })
            .await
            .unwrap();
        assert_eq!(info2, info);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(stages2.lock().unwrap().as_slice(), &[UpdateStage::Ready]);

        // Re-checking the same version keeps the ready package.
        updater.check(&client, linux_x64()).await.unwrap();
        assert!(updater.ready_package_path().is_ok());

        // Re-checking a different version clears the stale ready package.
        *holder.lock().unwrap() = release_json(
            &base,
            "v0.1.3",
            payload.len(),
            Some(&format!("sha256:{hex}")),
            false,
        );
        updater.check(&client, linux_x64()).await.unwrap();
        assert!(updater.ready_package_path().is_err());

        // Re-downloading v0.1.3 then re-checking with has_update == false clears ready.
        updater.download(&client, |_| {}).await.unwrap();
        assert!(updater.ready_package_path().is_ok());
        *holder.lock().unwrap() = release_json(
            &base,
            "v0.1.1",
            payload.len(),
            Some(&format!("sha256:{hex}")),
            false,
        );
        let up_to_date = updater.check(&client, linux_x64()).await.unwrap();
        assert!(!up_to_date.has_update);
        assert!(updater.ready_package_path().is_err());
    }

    #[tokio::test]
    async fn download_rejects_sha256_and_size_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = b"actual-bytes-12345".to_vec();
        let wrong_hash = format!("sha256:{}", "0".repeat(64));

        // SHA-256 mismatch
        let holder = Arc::new(Mutex::new(String::new()));
        let holder_srv = holder.clone();
        let bytes_srv = Arc::new(payload.clone());
        let app = Router::new()
            .route(
                "/repos/wy32428011/my-flash/releases/latest",
                get(move || {
                    let body = holder_srv.lock().unwrap().clone();
                    async move { body }
                }),
            )
            .route(
                "/download/app.AppImage",
                get(move || {
                    let data = bytes_srv.clone();
                    async move { data.as_ref().clone() }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        *holder.lock().unwrap() =
            release_json(&base, "v0.1.2", payload.len(), Some(&wrong_hash), false);

        let updater = Updater::for_test(
            tmp.path().to_path_buf(),
            base.clone(),
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        );
        let client = test_client();
        updater.check(&client, linux_x64()).await.unwrap();
        let err = updater.download(&client, |_| {}).await.unwrap_err();
        assert_eq!(err.to_string(), "安装包校验失败(SHA-256 不匹配)");
        assert!(!tmp
            .path()
            .join("0.1.2/my-flash_0.1.2_amd64.AppImage.part")
            .exists());
        assert!(!tmp
            .path()
            .join("0.1.2/my-flash_0.1.2_amd64.AppImage")
            .exists());

        // Size mismatch
        let right_hash = format!("sha256:{}", sha256_hex(&payload));
        *holder.lock().unwrap() = release_json(
            &base,
            "v0.1.2",
            payload.len() + 10,
            Some(&right_hash),
            false,
        );
        updater.check(&client, linux_x64()).await.unwrap();
        let err = updater.download(&client, |_| {}).await.unwrap_err();
        assert!(matches!(err, EngineError::SizeMismatch { .. }));
        assert!(!tmp
            .path()
            .join("0.1.2/my-flash_0.1.2_amd64.AppImage.part")
            .exists());
    }

    #[tokio::test]
    async fn download_can_be_cancelled_and_restarted() {
        let tmp = tempfile::tempdir().unwrap();
        let payload = vec![7u8; 4096];
        let hex = sha256_hex(&payload);
        let notify = Arc::new(Notify::new());
        let first_slow = Arc::new(AtomicUsize::new(1));
        let holder = Arc::new(Mutex::new(String::new()));
        let holder_srv = holder.clone();
        let bytes_srv = Arc::new(payload.clone());
        let notify_srv = notify.clone();
        let slow_flag = first_slow.clone();

        let app = Router::new()
            .route(
                "/repos/wy32428011/my-flash/releases/latest",
                get(move || {
                    let body = holder_srv.lock().unwrap().clone();
                    async move { body }
                }),
            )
            .route(
                "/download/app.AppImage",
                get(move || {
                    let data = bytes_srv.clone();
                    let notify = notify_srv.clone();
                    let is_slow = slow_flag.fetch_sub(1, Ordering::SeqCst) > 0;
                    async move {
                        if is_slow {
                            let first = data[..64].to_vec();
                            let rest = data[64..].to_vec();
                            let st = futures_util::stream::unfold(
                                (Some(first), Some(rest), notify),
                                |(first, rest, notify)| async move {
                                    if let Some(chunk) = first {
                                        notify.notify_waiters();
                                        return Some((
                                            Ok::<_, std::io::Error>(chunk),
                                            (None, rest, notify),
                                        ));
                                    }
                                    let rem = rest?;
                                    tokio::time::sleep(Duration::from_secs(30)).await;
                                    Some((Ok(rem), (None, None, notify)))
                                },
                            );
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_LENGTH, data.len())
                                .body(Body::from_stream(st))
                                .unwrap()
                        } else {
                            Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_LENGTH, data.len())
                                .body(Body::from(data.as_ref().clone()))
                                .unwrap()
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        *holder.lock().unwrap() = release_json(
            &base,
            "v0.1.2",
            payload.len(),
            Some(&format!("sha256:{hex}")),
            false,
        );

        let updater = Arc::new(Updater::for_test(
            tmp.path().to_path_buf(),
            base,
            GITHUB_REPO.into(),
            "0.1.1".into(),
            true,
        ));
        let client = test_client();
        updater.check(&client, linux_x64()).await.unwrap();

        let u_dl = updater.clone();
        let c_dl = client.clone();
        let handle = tokio::spawn(async move { u_dl.download(&c_dl, |_| {}).await });

        notify.notified().await;
        assert!(updater.cancel_download());
        let err = handle.await.unwrap().unwrap_err();
        assert_eq!(err.to_string(), "已取消下载更新");
        assert!(!tmp
            .path()
            .join("0.1.2/my-flash_0.1.2_amd64.AppImage.part")
            .exists());
        assert!(!updater.cancel_download());

        // Subsequent download succeeds after cancellation.
        let info = updater.download(&client, |_| {}).await.unwrap();
        assert!(info.sha256_verified);
        assert_eq!(info.size, payload.len() as u64);
    }
}
