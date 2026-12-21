//! 基于 `yt-dlp` 与 `ffmpeg` 的在线视频解析与下载封装。
//! 本模块不依赖 `tauri`，所有外部命令均禁止 shell 并严格校验参数与请求头日志脱敏。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::checksum::{self, HashAlgo};
use super::download;
use super::error::{EngineError, Result};
use super::filename;
use super::probe::{self, HttpHeaders};

const TOOL_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const INSPECT_TIMEOUT: Duration = Duration::from_secs(60);
const PROGRESS_PREFIX: &str = "MFPROG:";
const FILE_PREFIX: &str = "MFFILE:";
const MAX_STDERR_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub ytdlp_path: Option<String>,
    pub ytdlp_version: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub ffmpeg_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFormat {
    pub format_id: String,
    pub label: String,
    pub ext: String,
    pub resolution: Option<String>,
    pub filesize: Option<u64>,
    pub audio_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub formats: Vec<MediaFormat>,
}

#[derive(Debug, Clone)]
pub struct MediaSpec {
    pub url: String,
    pub format_id: String,
    pub dest_dir: PathBuf,
    pub file_name: String,
    pub headers: HttpHeaders,
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn candidate_paths(data_dir: &Path, override_path: &str, tool_base: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let trimmed = override_path.trim();
    if !trimmed.is_empty() {
        out.push(PathBuf::from(trimmed));
    }
    let bin = exe_name(tool_base);
    out.push(data_dir.join("bin").join(&bin));
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            out.push(dir.join(&bin));
        }
    }
    out
}

fn parse_ytdlp_version(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn parse_ffmpeg_version(stdout: &str) -> Option<String> {
    let first = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    if let Some(rest) = first.strip_prefix("ffmpeg version ") {
        let ver = rest.split_whitespace().next().unwrap_or(rest);
        let ver = ver.strip_prefix('n').unwrap_or(ver);
        return Some(ver.to_string());
    }
    Some(first.to_string())
}

async fn probe_tool_version(path: &Path, arg: &str, is_ffmpeg: bool) -> Option<String> {
    if !is_executable_file(path) {
        return None;
    }
    let fut = Command::new(path)
        .arg(arg)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();
    let out = tokio::time::timeout(TOOL_CHECK_TIMEOUT, fut)
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    if is_ffmpeg {
        parse_ffmpeg_version(&stdout)
    } else {
        parse_ytdlp_version(&stdout)
    }
}

pub async fn detect_tools(
    data_dir: &Path,
    ytdlp_override: &str,
    ffmpeg_override: &str,
) -> ToolStatus {
    let mut ytdlp_path = None;
    let mut ytdlp_version = None;
    for cand in candidate_paths(data_dir, ytdlp_override, "yt-dlp") {
        if let Some(ver) = probe_tool_version(&cand, "--version", false).await {
            ytdlp_path = Some(cand.to_string_lossy().into_owned());
            ytdlp_version = Some(ver);
            break;
        }
    }

    let mut ffmpeg_path = None;
    let mut ffmpeg_version = None;
    for cand in candidate_paths(data_dir, ffmpeg_override, "ffmpeg") {
        if let Some(ver) = probe_tool_version(&cand, "-version", true).await {
            ffmpeg_path = Some(cand.to_string_lossy().into_owned());
            ffmpeg_version = Some(ver);
            break;
        }
    }

    ToolStatus {
        ytdlp_path,
        ytdlp_version,
        ffmpeg_path,
        ffmpeg_version,
    }
}

const YTDLP_SHA256SUMS_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";

fn ytdlp_release_asset() -> Result<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok((
            "yt-dlp.exe",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
        )),
        ("windows", "aarch64") => Ok((
            "yt-dlp_arm64.exe",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_arm64.exe",
        )),
        ("windows", "x86") => Ok((
            "yt-dlp_x86.exe",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_x86.exe",
        )),
        ("macos", _) => Ok((
            "yt-dlp_macos",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos",
        )),
        ("linux", "x86_64") => Ok((
            "yt-dlp_linux",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux",
        )),
        ("linux", "aarch64") => Ok((
            "yt-dlp_linux_aarch64",
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux_aarch64",
        )),
        (os, arch) => Err(EngineError::Other(format!(
            "当前平台 ({os}/{arch}) 暂不支持自动下载 yt-dlp"
        ))),
    }
}

fn parse_sha256sums(content: &str, asset_name: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name_token = parts.next()?;
        let clean_name = name_token
            .strip_prefix('*')
            .unwrap_or(name_token)
            .strip_prefix("./")
            .unwrap_or_else(|| name_token.strip_prefix('*').unwrap_or(name_token));
        if clean_name == asset_name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

async fn fetch_expected_ytdlp_sha256(client: &Client, asset_name: &str) -> Result<String> {
    let sums_url = probe::validate_url(YTDLP_SHA256SUMS_URL)?;
    let out = probe::send_with_safe_redirects(
        client,
        Method::GET,
        &sums_url,
        &sums_url,
        &HttpHeaders::default(),
        None,
    )
    .await?;
    let status = out.resp.status();
    if !status.is_success() {
        return Err(EngineError::Other(format!(
            "无法获取 yt-dlp SHA2-256SUMS 校验表（状态码 {}）",
            status.as_u16()
        )));
    }
    let body = out.resp.bytes().await?;
    let text = String::from_utf8_lossy(&body);
    parse_sha256sums(&text, asset_name).ok_or_else(|| {
        EngineError::Other(format!(
            "SHA2-256SUMS 校验表中未找到资产 {asset_name} 的有效 SHA-256"
        ))
    })
}

pub async fn install_ytdlp(client: &Client, data_dir: &Path) -> Result<ToolStatus> {
    let (asset_name, url_str) = ytdlp_release_asset()?;
    let expected_sha256 = fetch_expected_ytdlp_sha256(client, asset_name).await?;
    let url = probe::validate_url(url_str)?;
    let bin_dir = data_dir.join("bin");
    fs::create_dir_all(&bin_dir).await?;
    let dest = bin_dir.join(exe_name("yt-dlp"));
    let tmp = bin_dir.join(format!("{}.tmp", exe_name("yt-dlp")));

    let out = probe::send_with_safe_redirects(
        client,
        Method::GET,
        &url,
        &url,
        &HttpHeaders::default(),
        None,
    )
    .await?;
    let status = out.resp.status();
    if !status.is_success() {
        return Err(EngineError::Status(status.as_u16()));
    }

    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp)
        .await?;
    let mut stream = out.resp.bytes_stream();
    let copy_res: Result<()> = async {
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            file.write_all(&bytes).await?;
        }
        file.flush().await?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&tmp).await;
        return Err(e);
    }

    let actual_sha256 = match checksum::compute_file_hash(&tmp, HashAlgo::Sha256).await {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&tmp).await;
            return Err(e);
        }
    };
    if actual_sha256 != expected_sha256 {
        let _ = fs::remove_file(&tmp).await;
        return Err(EngineError::Other(format!(
            "yt-dlp 二进制 SHA-256 校验失败: 期望 {expected_sha256}, 实际 {actual_sha256}"
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o755);
        if let Err(e) = fs::set_permissions(&tmp, perms).await {
            let _ = fs::remove_file(&tmp).await;
            return Err(e.into());
        }
    }

    if let Err(e) = fs::rename(&tmp, &dest).await {
        let _ = fs::remove_file(&tmp).await;
        return Err(e.into());
    }
    let dest_str = dest.to_string_lossy().into_owned();
    let status = detect_tools(data_dir, &dest_str, "").await;
    if status.ytdlp_version.is_none() {
        return Err(EngineError::Other(
            "yt-dlp 下载完成但无法正常执行，请检查文件权限或网络".into(),
        ));
    }
    Ok(status)
}

// ---- 安全参数校验、临时凭据配置与构造 ----

struct SecretConfigGuard {
    path: PathBuf,
}

impl SecretConfigGuard {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SecretConfigGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn quote_ytdlp_config_arg(val: &str) -> String {
    let escaped = val.replace('\'', "'\\''");
    format!("'{escaped}'")
}

fn format_secret_config(headers: &HttpHeaders) -> Option<String> {
    let mut lines = Vec::new();
    if let Some(ref raw) = headers.cookie {
        if let Some(v) = sanitize_header_value(raw) {
            let arg = quote_ytdlp_config_arg(&format!("Cookie: {v}"));
            lines.push(format!("--add-header {arg}"));
        }
    }
    if let Some(ref raw) = headers.authorization {
        if let Some(v) = sanitize_header_value(raw) {
            let arg = quote_ytdlp_config_arg(&format!("Authorization: {v}"));
            lines.push(format!("--add-header {arg}"));
        }
    }
    if lines.is_empty() {
        None
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        Some(out)
    }
}

fn create_secret_config(headers: &HttpHeaders) -> Result<Option<SecretConfigGuard>> {
    let Some(contents) = format_secret_config(headers) else {
        return Ok(None);
    };
    let tmp_dir = std::env::temp_dir();
    for _ in 0..8 {
        let mut rand_bytes = [0u8; 16];
        getrandom::fill(&mut rand_bytes)
            .map_err(|e| EngineError::Other(format!("生成临时配置随机名失败: {e}")))?;
        let path = tmp_dir.join(format!("my-flash-ytdlp-{}.conf", hex::encode(rand_bytes)));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                use std::io::Write;
                let guard = SecretConfigGuard { path };
                file.write_all(contents.as_bytes())?;
                file.flush()?;
                return Ok(Some(guard));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(EngineError::Other(
        "创建 yt-dlp 临时凭据配置文件失败".into(),
    ))
}

fn validate_media_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EngineError::InvalidUrl("链接为空".into()));
    }
    if trimmed.starts_with('-') {
        return Err(EngineError::InvalidUrl("视频链接不得以 '-' 开头".into()));
    }
    let parsed = probe::validate_url(trimmed)?;
    Ok(parsed.to_string())
}

fn sanitize_header_value(val: &str) -> Option<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.contains('\r') || trimmed.contains('\n') {
        return None;
    }
    Some(trimmed.to_string())
}

/// 仅向命令行附加非敏感参数（`Cookie` 与 `Authorization` 强制走 `0o600` 临时配置文件）。
fn push_common_args(args: &mut Vec<String>, headers: &HttpHeaders, proxy: &str) -> Result<()> {
    let p = proxy.trim();
    if !p.is_empty() {
        if p.starts_with('-') || p.contains('\r') || p.contains('\n') {
            return Err(EngineError::Other("代理地址格式非法".into()));
        }
        args.push("--proxy".into());
        args.push(p.to_string());
    }
    if let Some(ref raw) = headers.referer {
        if let Some(v) = sanitize_header_value(raw) {
            args.push("--add-header".into());
            args.push(format!("Referer: {v}"));
        }
    }
    if let Some(ref raw) = headers.user_agent {
        if let Some(v) = sanitize_header_value(raw) {
            args.push("--add-header".into());
            args.push(format!("User-Agent: {v}"));
        }
    }
    Ok(())
}

fn build_inspect_args(
    url: &str,
    headers: &HttpHeaders,
    proxy: &str,
    secret_config: Option<&Path>,
) -> Result<Vec<String>> {
    let safe_url = validate_media_url(url)?;
    let mut args = vec!["--ignore-config".to_string()];
    if let Some(cfg) = secret_config {
        args.push("--config-locations".to_string());
        args.push(cfg.to_string_lossy().into_owned());
    }
    args.extend([
        "--no-exec".to_string(),
        "--dump-json".to_string(),
        "--no-playlist".to_string(),
        "--no-warnings".to_string(),
    ]);
    push_common_args(&mut args, headers, proxy)?;
    args.push("--".to_string());
    args.push(safe_url);
    Ok(args)
}

fn build_format_selector(format_id: &str, has_ffmpeg: bool) -> String {
    let id = format_id.trim();
    if id.is_empty() || id == "best" {
        return if has_ffmpeg {
            "bv*+ba/b".to_string()
        } else {
            "b".to_string()
        };
    }
    if id == "bestaudio" {
        return "ba/b".to_string();
    }
    if id.contains('+') || id.contains('/') || id.starts_with("best") {
        return id.to_string();
    }
    if has_ffmpeg {
        // 若用户选中的是仅视频轨（acodec=none），自动混流最佳音轨；若是封装或纯音频轨则直接回退原 ID
        format!("bv[format_id={id}]+ba/{id}")
    } else {
        id.to_string()
    }
}

fn output_template(dest_dir: &Path, file_name: &str) -> String {
    let trimmed = file_name.trim();
    if trimmed.is_empty() {
        return dest_dir
            .join("%(title).120s.%(ext)s")
            .to_string_lossy()
            .into_owned();
    }
    let sanitized = filename::sanitize(trimmed);
    let stem = Path::new(&sanitized)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&sanitized);
    dest_dir
        .join(format!("{stem}.%(ext)s"))
        .to_string_lossy()
        .into_owned()
}

fn build_download_args(
    spec: &MediaSpec,
    proxy: &str,
    speed_limit_kb: u64,
    ffmpeg_path: Option<&Path>,
    secret_config: Option<&Path>,
) -> Result<Vec<String>> {
    let safe_url = validate_media_url(&spec.url)?;
    let fid = spec.format_id.trim();
    if fid.starts_with('-') {
        return Err(EngineError::Other("format_id 不得以 '-' 开头".into()));
    }
    let has_ffmpeg = ffmpeg_path.is_some();
    let selector = build_format_selector(fid, has_ffmpeg);
    let template = output_template(&spec.dest_dir, &spec.file_name);

    let mut args = vec!["--ignore-config".to_string()];
    if let Some(cfg) = secret_config {
        args.push("--config-locations".to_string());
        args.push(cfg.to_string_lossy().into_owned());
    }
    args.extend([
        "--no-exec".to_string(),
        "--no-playlist".to_string(),
        "--no-warnings".to_string(),
        "--newline".to_string(),
        "--no-simulate".to_string(),
        "--progress-template".to_string(),
        format!(
            "{PROGRESS_PREFIX}%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s"
        ),
        "--print".to_string(),
        format!("after_move:{FILE_PREFIX}%(filepath)s"),
        "-f".to_string(),
        selector,
        "-o".to_string(),
        template,
    ]);
    if let Some(ffmpeg) = ffmpeg_path {
        if let Some(parent) = ffmpeg.parent() {
            if !parent.as_os_str().is_empty() {
                args.push("--ffmpeg-location".to_string());
                args.push(parent.to_string_lossy().into_owned());
            }
        }
        args.push("--merge-output-format".to_string());
        args.push("mp4".to_string());
    }
    if speed_limit_kb > 0 {
        args.push("--limit-rate".to_string());
        args.push(format!("{speed_limit_kb}K"));
    }
    push_common_args(&mut args, &spec.headers, proxy)?;
    args.push("--".to_string());
    args.push(safe_url);
    Ok(args)
}

fn header_keys_for_log(headers: &HttpHeaders) -> Vec<&'static str> {
    let mut keys = Vec::new();
    if headers
        .referer
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        keys.push("Referer");
    }
    if headers
        .user_agent
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        keys.push("User-Agent");
    }
    if headers
        .cookie
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        keys.push("Cookie");
    }
    if headers
        .authorization
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        keys.push("Authorization");
    }
    keys
}

// ---- `--dump-json` 与进度模板解析 ----

#[derive(Debug, Deserialize)]
struct RawYtDlpInfo {
    title: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    formats: Option<Vec<RawYtDlpFormat>>,
}

#[derive(Debug, Deserialize)]
struct RawYtDlpFormat {
    format_id: Option<String>,
    ext: Option<String>,
    format_note: Option<String>,
    resolution: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    vcodec: Option<String>,
    acodec: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    tbr: Option<f64>,
    abr: Option<f64>,
}

fn parse_dump_json(fallback_url: &str, raw_stdout: &str) -> Result<MediaInfo> {
    let trimmed = raw_stdout.trim();
    let raw: RawYtDlpInfo = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(first_err) => raw_stdout
            .lines()
            .rev()
            .map(str::trim)
            .filter(|l| l.starts_with('{'))
            .find_map(|l| serde_json::from_str::<RawYtDlpInfo>(l).ok())
            .ok_or_else(|| EngineError::Other(format!("解析 yt-dlp JSON 失败: {first_err}")))?,
    };

    let thumbnail = raw.thumbnail.filter(|t| {
        let lower = t.trim().to_ascii_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    });

    let mut videos: Vec<(u32, u64, u64, MediaFormat)> = Vec::new();
    let mut audios: Vec<(u64, u64, MediaFormat)> = Vec::new();

    for f in raw.formats.unwrap_or_default() {
        let Some(format_id) = f.format_id.filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let ext = f.ext.unwrap_or_else(|| "mp4".to_string());
        if ext.eq_ignore_ascii_case("mhtml") {
            continue;
        }
        let note_lower = f.format_note.as_deref().unwrap_or("").to_ascii_lowercase();
        if note_lower.contains("storyboard") {
            continue;
        }
        let vcodec = f.vcodec.as_deref().unwrap_or("none");
        let acodec = f.acodec.as_deref().unwrap_or("none");
        let has_video = !vcodec.is_empty() && vcodec != "none";
        let has_audio = !acodec.is_empty() && acodec != "none";
        if !has_video && !has_audio {
            continue;
        }
        let filesize = f.filesize.or(f.filesize_approx);
        let audio_only = !has_video && has_audio;

        if audio_only {
            let abr_key = f.abr.or(f.tbr).unwrap_or(0.0).max(0.0) as u64;
            let label = match f.abr {
                Some(abr) if abr > 0.0 => format!("音频 · {ext} ({abr:.0}kbps)"),
                _ => format!("音频 · {ext}"),
            };
            audios.push((
                abr_key,
                filesize.unwrap_or(0),
                MediaFormat {
                    format_id,
                    label,
                    ext,
                    resolution: None,
                    filesize,
                    audio_only: true,
                },
            ));
        } else {
            let height = f.height.unwrap_or(0);
            let resolution = f
                .resolution
                .filter(|r| !r.is_empty() && !r.eq_ignore_ascii_case("audio only"))
                .or_else(|| match (f.width, f.height) {
                    (Some(w), Some(h)) if h > 0 => Some(format!("{w}x{h}")),
                    (_, Some(h)) if h > 0 => Some(format!("{h}p")),
                    _ => None,
                });
            let res_label = f
                .height
                .filter(|&h| h > 0)
                .map(|h| format!("{h}p"))
                .or_else(|| resolution.clone())
                .unwrap_or_else(|| "视频".to_string());
            let label = if has_audio {
                format!("{res_label} · {ext}")
            } else {
                format!("{res_label} · {ext}（自动合并音频）")
            };
            let tbr_key = f.tbr.unwrap_or(0.0).max(0.0) as u64;
            videos.push((
                height,
                tbr_key,
                filesize.unwrap_or(0),
                MediaFormat {
                    format_id,
                    label,
                    ext,
                    resolution,
                    filesize,
                    audio_only: false,
                },
            ));
        }
    }

    videos.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| b.2.cmp(&a.2))
    });
    audios.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let mut formats = Vec::with_capacity(videos.len() + audios.len() + 1);
    if !videos.is_empty() {
        formats.push(MediaFormat {
            format_id: "best".to_string(),
            label: "最佳画质（自动合并）".to_string(),
            ext: "mp4".to_string(),
            resolution: videos.first().and_then(|v| v.3.resolution.clone()),
            filesize: None,
            audio_only: false,
        });
    }
    formats.extend(videos.into_iter().map(|v| v.3));
    formats.extend(audios.into_iter().map(|a| a.2));

    Ok(MediaInfo {
        url: fallback_url.to_string(),
        title: raw
            .title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "video".to_string()),
        uploader: raw
            .uploader
            .or(raw.channel)
            .filter(|s| !s.trim().is_empty()),
        duration: raw.duration.filter(|d| d.is_finite() && *d >= 0.0),
        thumbnail,
        formats,
    })
}

fn parse_num_field(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("na")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return None;
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as u64)
}

fn parse_progress_line(line: &str) -> Option<(u64, Option<u64>, u64)> {
    let body = line.trim().strip_prefix(PROGRESS_PREFIX)?;
    let mut parts = body.split('|');
    let dl = parse_num_field(parts.next()?).unwrap_or(0);
    let total = parse_num_field(parts.next().unwrap_or(""));
    let total_est = parse_num_field(parts.next().unwrap_or(""));
    let speed = parse_num_field(parts.next().unwrap_or("")).unwrap_or(0);
    Some((dl, total.or(total_est), speed))
}

fn append_stderr(buf: &mut Vec<u8>, line: &str) {
    if buf.len() >= MAX_STDERR_BYTES {
        let keep = MAX_STDERR_BYTES / 2;
        buf.drain(..buf.len() - keep);
    }
    buf.extend_from_slice(line.as_bytes());
    buf.push(b'\n');
}

fn find_downloaded_file(dest_dir: &Path, desired_name: &str) -> Option<PathBuf> {
    let sanitized = filename::sanitize(desired_name);
    let stem = Path::new(&sanitized)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let rd = std::fs::read_dir(dest_dir).ok()?;
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("part") | Some("ytdl") | Some("tmp")) {
            continue;
        }
        let file_stem = path.file_stem().and_then(|s| s.to_str());
        if file_stem == Some(stem) {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if best.as_ref().is_none_or(|(t, _)| mtime >= *t) {
                best = Some((mtime, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub async fn inspect_media(
    url: &str,
    headers: &HttpHeaders,
    proxy: &str,
    tools: &ToolStatus,
) -> Result<MediaInfo> {
    let ytdlp = tools
        .ytdlp_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| EngineError::Other("未检测到 yt-dlp，请先在设置中安装或配置路径".into()))?;
    let secret_cfg = create_secret_config(headers)?;
    let args = build_inspect_args(
        url,
        headers,
        proxy,
        secret_cfg.as_ref().map(SecretConfigGuard::path),
    )?;
    tracing::info!(
        tool = "yt-dlp",
        action = "inspect",
        header_keys = ?header_keys_for_log(headers),
        "调用 yt-dlp 解析媒体信息"
    );

    let fut = Command::new(ytdlp)
        .args(&args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let output = tokio::time::timeout(INSPECT_TIMEOUT, fut)
        .await
        .map_err(|_| EngineError::Other("yt-dlp 解析超时".into()))??;
    drop(secret_cfg);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(EngineError::Other(if msg.is_empty() {
            "yt-dlp 解析失败".into()
        } else {
            format!("yt-dlp 解析失败: {msg}")
        }));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_dump_json(url, &stdout)
}

pub async fn run_media(
    spec: MediaSpec,
    proxy: &str,
    speed_limit_kb: u64,
    tools: &ToolStatus,
    cancel: CancellationToken,
    on_progress: download::ProgressFn,
) -> Result<(download::Outcome, PathBuf)> {
    let ytdlp = tools
        .ytdlp_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| EngineError::Other("未检测到 yt-dlp，请先在设置中安装或配置路径".into()))?;
    let ffmpeg_path = tools
        .ffmpeg_path
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_file());

    fs::create_dir_all(&spec.dest_dir).await?;
    let _secret_cfg = create_secret_config(&spec.headers)?;
    let args = build_download_args(
        &spec,
        proxy,
        speed_limit_kb,
        ffmpeg_path,
        _secret_cfg.as_ref().map(SecretConfigGuard::path),
    )?;
    tracing::info!(
        tool = "yt-dlp",
        action = "download",
        header_keys = ?header_keys_for_log(&spec.headers),
        "调用 yt-dlp 下载媒体"
    );

    let mut child = Command::new(ytdlp)
        .args(&args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdout_lines = child.stdout.take().map(|s| BufReader::new(s).lines());
    let mut stderr_lines = child.stderr.take().map(|s| BufReader::new(s).lines());
    let mut stderr_buf = Vec::new();
    let mut last_downloaded = 0u64;
    let mut reported_path: Option<PathBuf> = None;
    let fallback_path =
        spec.dest_dir
            .join(filename::sanitize(if spec.file_name.trim().is_empty() {
                "video.mp4"
            } else {
                &spec.file_name
            }));

    let mut stdout_done = stdout_lines.is_none();
    let mut stderr_done = stderr_lines.is_none();
    let mut cancelled = false;

    while !stdout_done || !stderr_done {
        tokio::select! {
            _ = cancel.cancelled() => {
                cancelled = true;
                let _ = child.kill().await;
                break;
            }
            line = async {
                match stdout_lines.as_mut() {
                    Some(r) => r.next_line().await,
                    None => Ok(None),
                }
            }, if !stdout_done => {
                match line {
                    Ok(Some(l)) => {
                        if let Some((dl, _total, speed)) = parse_progress_line(&l) {
                            last_downloaded = dl;
                            on_progress(download::Progress {
                                downloaded: dl,
                                speed,
                                segments: Vec::new(),
                                restarted: false,
                                active_threads: 1,
                            });
                        } else if let Some(fp) = l.trim().strip_prefix(FILE_PREFIX) {
                            let trimmed = fp.trim();
                            if !trimmed.is_empty() {
                                reported_path = Some(PathBuf::from(trimmed));
                            }
                        }
                    }
                    _ => stdout_done = true,
                }
            }
            line = async {
                match stderr_lines.as_mut() {
                    Some(r) => r.next_line().await,
                    None => Ok(None),
                }
            }, if !stderr_done => {
                match line {
                    Ok(Some(l)) => append_stderr(&mut stderr_buf, &l),
                    _ => stderr_done = true,
                }
            }
        }
    }

    let status = child.wait().await?;
    on_progress(download::Progress {
        downloaded: last_downloaded,
        speed: 0,
        segments: Vec::new(),
        restarted: false,
        active_threads: 0,
    });

    if cancelled || cancel.is_cancelled() {
        return Ok((download::Outcome::Paused, fallback_path));
    }
    if !status.success() {
        let msg = String::from_utf8_lossy(&stderr_buf);
        let trimmed = msg.trim();
        return Err(EngineError::Other(if trimmed.is_empty() {
            "yt-dlp 下载失败".into()
        } else {
            format!("yt-dlp 下载失败: {trimmed}")
        }));
    }

    // 校验最终路径确实位于目标目录内，防止意外越界
    let canon_dest = std::fs::canonicalize(&spec.dest_dir).ok();
    let resolved = reported_path
        .filter(|p| {
            p.is_file()
                && match (&canon_dest, std::fs::canonicalize(p).ok()) {
                    (Some(base), Some(cp)) => cp.starts_with(base),
                    _ => p.starts_with(&spec.dest_dir),
                }
        })
        .or_else(|| find_downloaded_file(&spec.dest_dir, &spec.file_name))
        .unwrap_or(fallback_path);

    let total = fs::metadata(&resolved)
        .await
        .map(|m| m.len())
        .unwrap_or(last_downloaded);
    Ok((download::Outcome::Completed { total }, resolved))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_versions() {
        assert_eq!(
            parse_ytdlp_version("2025.01.15\n").as_deref(),
            Some("2025.01.15")
        );
        assert_eq!(
            parse_ffmpeg_version("ffmpeg version n6.1.1-static Copyright (c) 2000-2023\n")
                .as_deref(),
            Some("6.1.1-static")
        );
        assert_eq!(
            parse_ffmpeg_version("ffmpeg version 7.0 built with gcc\n").as_deref(),
            Some("7.0")
        );
        assert_eq!(parse_ytdlp_version("  \n"), None);
    }

    #[test]
    fn parses_progress_template_lines() {
        assert_eq!(
            parse_progress_line("MFPROG:1048576|10485760|NA|524288.5"),
            Some((1_048_576, Some(10_485_760), 524_288))
        );
        assert_eq!(
            parse_progress_line("MFPROG:2048|NA|8192|NA"),
            Some((2048, Some(8192), 0))
        );
        assert_eq!(
            parse_progress_line("MFPROG:None|NA|None|100"),
            Some((0, None, 100))
        );
        assert_eq!(parse_progress_line("random log line"), None);
    }

    #[test]
    fn parses_dump_json_filters_and_sorts() {
        let sample = r#"{
            "title": "Demo Video",
            "uploader": "Alice",
            "duration": 123.5,
            "thumbnail": "https://img.example.com/t.jpg",
            "formats": [
                {"format_id": "sb0", "ext": "mhtml", "format_note": "storyboard", "vcodec": "none", "acodec": "none"},
                {"format_id": "140", "ext": "m4a", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128.0, "filesize": 1000},
                {"format_id": "251", "ext": "webm", "vcodec": "none", "acodec": "opus", "abr": 160.0, "filesize": 1200},
                {"format_id": "18", "ext": "mp4", "width": 640, "height": 360, "vcodec": "avc1", "acodec": "mp4a", "tbr": 500.0, "filesize": 5000},
                {"format_id": "137", "ext": "mp4", "width": 1920, "height": 1080, "vcodec": "avc1", "acodec": "none", "tbr": 4000.0, "filesize_approx": 40000}
            ]
        }"#;
        let info = parse_dump_json("https://example.com/watch?v=1", sample).unwrap();
        assert_eq!(info.title, "Demo Video");
        assert_eq!(info.uploader.as_deref(), Some("Alice"));
        assert_eq!(info.duration, Some(123.5));
        assert_eq!(
            info.thumbnail.as_deref(),
            Some("https://img.example.com/t.jpg")
        );
        // 1 个合成 best + 2 个视频 + 2 个纯音频（mhtml storyboard 已过滤）
        assert_eq!(info.formats.len(), 5);
        assert_eq!(info.formats[0].format_id, "best");
        assert_eq!(info.formats[1].format_id, "137");
        assert_eq!(info.formats[2].format_id, "18");
        assert_eq!(info.formats[3].format_id, "251");
        assert!(info.formats[3].audio_only);
        assert_eq!(info.formats[4].format_id, "140");
    }

    #[test]
    fn command_args_enforce_safety() {
        let headers = HttpHeaders {
            referer: Some("https://example.com".into()),
            user_agent: Some("my-ua".into()),
            cookie: Some("sid=secret_cookie".into()),
            authorization: Some("Bearer secret_tok".into()),
        };
        assert!(build_inspect_args("file:///etc/passwd", &headers, "", None).is_err());
        assert!(build_inspect_args("--exec=evil", &headers, "", None).is_err());
        assert!(build_inspect_args(" -f", &headers, "", None).is_err());

        let cfg = Path::new("/tmp/fake-secret.conf");
        let args = build_inspect_args(
            "https://example.com/video",
            &headers,
            "http://127.0.0.1:7890",
            Some(cfg),
        )
        .unwrap();
        let ignore_pos = args.iter().position(|a| a == "--ignore-config").unwrap();
        let cfg_pos = args.iter().position(|a| a == "--config-locations").unwrap();
        assert!(ignore_pos < cfg_pos);
        assert_eq!(args[cfg_pos + 1], "/tmp/fake-secret.conf");
        assert!(args.contains(&"--no-exec".to_string()));
        assert!(args.contains(&"--dump-json".to_string()));
        let sep_pos = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[sep_pos + 1], "https://example.com/video");
        // 敏感凭据绝不能出现在 argv 中
        assert!(!args.iter().any(|a| a.contains("secret_cookie")));
        assert!(!args.iter().any(|a| a.contains("secret_tok")));
        assert!(!args.iter().any(|a| a.starts_with("Cookie:")));
        assert!(!args.iter().any(|a| a.starts_with("Authorization:")));
        // 非敏感头仍正常透传
        assert!(args.iter().any(|a| a == "Referer: https://example.com"));
        assert!(args.iter().any(|a| a == "User-Agent: my-ua"));

        let dl_args = build_download_args(
            &MediaSpec {
                url: "https://example.com/v".into(),
                format_id: "137".into(),
                dest_dir: PathBuf::from("/tmp/dl"),
                file_name: "clip.mp4".into(),
                headers: headers.clone(),
            },
            "http://127.0.0.1:7890",
            2048,
            Some(Path::new("/usr/bin/ffmpeg")),
            Some(cfg),
        )
        .unwrap();
        let dl_ignore_pos = dl_args.iter().position(|a| a == "--ignore-config").unwrap();
        let dl_cfg_pos = dl_args
            .iter()
            .position(|a| a == "--config-locations")
            .unwrap();
        assert!(dl_ignore_pos < dl_cfg_pos);
        assert!(dl_args.contains(&"--no-exec".to_string()));
        assert!(dl_args.contains(&"--limit-rate".to_string()));
        assert!(dl_args.contains(&"2048K".to_string()));
        assert!(dl_args.contains(&"--ffmpeg-location".to_string()));
        assert!(dl_args.contains(&"bv[format_id=137]+ba/137".to_string()));
        assert!(!dl_args.iter().any(|a| a.contains("secret_cookie")));
        assert!(!dl_args.iter().any(|a| a.contains("secret_tok")));
        let sep = dl_args.iter().position(|a| a == "--").unwrap();
        assert_eq!(dl_args[sep + 1], "https://example.com/v");
    }

    #[test]
    fn secret_config_file_permissions_quoting_and_cleanup() {
        assert!(format_secret_config(&HttpHeaders::default()).is_none());

        let injected = HttpHeaders {
            referer: None,
            user_agent: None,
            cookie: Some("sid=bad\r\n--exec evil".into()),
            authorization: Some("Bearer a'b".into()),
        };
        let guard = create_secret_config(&injected).unwrap().unwrap();
        let path = guard.path().to_path_buf();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.contains("sid=bad"));
        assert!(!content.contains("--exec"));
        assert!(content.contains("--add-header 'Authorization: Bearer a'\\''b'"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        drop(guard);
        assert!(
            !path.exists(),
            "SecretConfigGuard Drop 必须立即删除临时文件"
        );
    }

    #[test]
    fn parse_sha256sums_handles_formats_and_rejects_bad() {
        let h1 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let h2 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let h3 = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let sums = format!(
            "# comment line\n\
{h1}  yt-dlp_linux\n\
{h2} *yt-dlp.exe\n\
{h3}  ./yt-dlp_macos\n\
short_bad_hash  yt-dlp_linux_aarch64\n\
{h2}  other-file\n"
        );
        assert_eq!(
            parse_sha256sums(&sums, "yt-dlp_linux").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(parse_sha256sums(&sums, "yt-dlp.exe").as_deref(), Some(h2));
        assert_eq!(parse_sha256sums(&sums, "yt-dlp_macos").as_deref(), Some(h3));
        assert_eq!(parse_sha256sums(&sums, "yt-dlp_linux_aarch64"), None);
        assert_eq!(parse_sha256sums(&sums, "missing"), None);
    }
}
