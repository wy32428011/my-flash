use std::path::{Path, PathBuf};

const RESERVED: [&str; 33] = [
    "CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3",
    "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];
const MAX_NAME_CHARS: usize = 180;

/// 检查文件名(去掉第一个 `.` 及之后部分并去除末尾空白)是否为 Windows 保留设备名。
pub(crate) fn is_windows_reserved(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    RESERVED.contains(&stem.as_str())
}

/// 净化不可信的文件名:去掉路径成分、非法字符、保留名,限制长度。
pub fn sanitize(raw: &str) -> String {
    // 只取最后一段,杜绝 `..`、绝对路径、盘符
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut name: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    name = name
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    if name.is_empty() {
        return "download".to_string();
    }
    if name.chars().count() > MAX_NAME_CHARS {
        let path = Path::new(&name);
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.chars().count() <= 16)
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let keep = MAX_NAME_CHARS.saturating_sub(ext.chars().count());
        let stem: String = name.chars().take(keep).collect();
        name = format!("{stem}{ext}");
    }
    if is_windows_reserved(&name) {
        name = format!("_{name}");
    }
    name
}

/// 从 Content-Disposition 取文件名,优先 RFC 5987 的 `filename*`。
pub fn from_content_disposition(header: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    if let Some(i) = lower.find("filename*=") {
        let v = header[i + "filename*=".len()..].split(';').next()?.trim();
        // charset'lang'percent-encoded
        let encoded = v.splitn(3, '\'').nth(2).unwrap_or(v);
        let decoded = percent_encoding::percent_decode_str(encoded)
            .decode_utf8_lossy()
            .to_string();
        if !decoded.is_empty() {
            return Some(decoded);
        }
    }
    let mut search = 0;
    while let Some(rel) = lower[search..].find("filename=") {
        let i = search + rel;
        search = i + "filename=".len();
        // 跳过 `filename*=` 已处理;这里要求前一个字符不是 '*'(此处 find 的是 "filename=" 故不会匹配 filename*=)
        let v = header[search..].split(';').next()?.trim().trim_matches('"');
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

pub fn from_url(url: &url::Url) -> Option<String> {
    let last = url.path_segments()?.rev().find(|s| !s.is_empty())?;
    let decoded = percent_encoding::percent_decode_str(last)
        .decode_utf8_lossy()
        .to_string();
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// 在 `dir` 下找一个不与已有文件(含 `.part`)冲突的文件名,冲突时追加 ` (n)`。
pub fn unique_name(dir: &Path, name: &str) -> String {
    let taken = |n: &str| {
        let p: PathBuf = dir.join(n);
        p.exists() || dir.join(format!("{n}.part")).exists()
    };
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = split_ext(name);
    for i in 1..10_000 {
        let candidate = format!("{stem} ({i}){ext}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    name.to_string()
}
