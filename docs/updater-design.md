# 自动更新设计(GitHub Releases 直连)

状态:前后端均已实现,本文是前后端接口契约;实现与本文不一致时以本文为准并同步修改本文。

## 范围

- 零签名密钥方案,直接兼容现有 `.github/workflows/release.yml` 发布的 GitHub Release 产物。
- 使用 `Settings.proxy`(默认 `http://127.0.0.1:7890`,清空回退系统代理)对应的实时 `reqwest::Client` 检查与下载更新,不另建绕过代理的客户端。
- 校验 GitHub Releases API 返回的资源 `digest`(`sha256:<64 hex>`)与文件大小;支持进度推送、取消下载、缓存复用与各平台安装启动。
- 明确不做:Tauri updater 私钥签名、增量补丁、自动静默覆盖运行中的 Windows/macOS 安装包。

## 后端

### 依赖

将已有 `sha2 = "0.11.1"` 从 `[dev-dependencies]` 移至 `[dependencies]`,不新增任何外部依赖,也不开启 `reqwest` 的 `json` feature(通过 `serde_json::from_slice` 解析响应)。

### 模块

- `engine/updater.rs`(不依赖 `tauri`):
  - 常量:`GITHUB_REPO = "wy32428011/my-flash"`、`GITHUB_API_BASE = "https://api.github.com"`、`CURRENT_VERSION = env!("CARGO_PKG_VERSION")`。
  - `SemVer`:支持可选 `v`/`V` 前缀、`major.minor.patch`、可选 `-prerelease`(正式版 > 同版本预发布版)及忽略 `+build`。
  - `TargetPlatform`:`OsKind::{Windows, Macos, Linux}`、`ArchKind::{X64, Arm64}`、`LinuxPkgKind::{AppImage, Deb, Rpm, Other}`。Linux 下优先检测 `APPIMAGE` 环境变量,其次 `/usr/bin/dpkg`、`/usr/bin/rpm`。
  - `select_asset`:跳过 `.sig`/`.json`/`.txt`/`.sha256`/`.blockmap`:
    - Windows:`*-setup.exe` > `*.exe` > `*.msi`(严格区分 `x64`/`x86_64`/`amd64` 与 `arm64`/`aarch64`)。
    - macOS:对应架构 `.dmg` > `universal.dmg`。
    - Linux:按 `linux_pkg` 偏好排列(`.AppImage` / `.deb` / `.rpm`)。
  - `Updater`:
    - `check(client, platform)`:`GET {api_base}/repos/{repo}/releases/latest`,带 `Accept: application/vnd.github+json`、`X-GitHub-Api-Version: 2022-11-28`,限制响应体 ≤ 2 MiB;404 返回 `"仓库暂无已发布版本"`,403/429 返回 `"GitHub API 请求受限，请稍后重试或检查代理设置"`;忽略 `draft || prerelease`(`hasUpdate: false`)。
    - `download(client, on_progress)`:写入 `<app_cache_dir>/updates/<sanitized_version>/<sanitized_name>.part`,下载前清理旧版本子目录;若同版本且同文件已在缓存且大小(及 `sha256`)匹配,直接推送 `ready` 并返回;同一时刻仅允许一个下载任务(RAII guard 确保异常/取消/完成均释放锁);流式写入时增量计算 SHA-256,按 ≥150ms 节流推送进度与 2 秒滑动窗口速度;EOF 后依次校验大小与 SHA-256,任一失败立即删除 `.part` 并报错;校验通过后原子重命名。
    - `cancel_download()`:触发当前下载的 `CancellationToken`,清理 `.part`。
    - `ready_package_path()`:校验文件存在、大小一致且规范路径位于 `updates_dir` 内。
- `engine/manager.rs`:新增 `pub fn http_client(&self) -> Client` 暴露当前代理配置下的 `reqwest::Client`。
- `engine/db.rs`:`Settings` 新增 `pub auto_check_update: bool`(默认 `true`,JSON 为 `autoCheckUpdate`)。`Settings` 已标记 `#[serde(rename_all = "camelCase", default)]`,旧 SQLite 数据无需表结构迁移。
- `updater_install.rs`(Tauri 层):
  - Windows:先 `manager.shutdown().await`,再启动 `.exe` 或 `msiexec /i <path>`,延迟 150ms 调用 `app.exit(0)`。
  - macOS:调用 `open <path>`,提示用户拖入「应用程序」文件夹。
  - Linux:若处于 AppImage 环境(`APPIMAGE` 环境变量存在)且包为 `.AppImage`,在目标目录创建临时文件并复制、赋予 `0o755`、原子重命名覆盖原 AppImage,再关闭任务、重启新 AppImage 并延迟 150ms 退出;否则若为 `.AppImage` 先赋予 `0o755`,优先使用 `opener.open_path`,失败回退 `reveal_item_in_dir`。

### 安全约束

- 下载地址及重定向后的最终地址均校验为 `https`、无 userinfo、默认端口,且 host 属于 `github.com`、`*.github.com` 或 `*.githubusercontent.com`(仅测试模式允许 `http` 回环地址)。
- `open_external_url` 仅允许 `https://github.com/wy32428011/my-flash/...`,拒绝其它域名/协议/非默认端口/userinfo/`..`/编码穿越与反斜杠。
- `install_update` 不接收前端传入的路径,仅安装后端状态中已校验的更新包。
- 应用退出(`RunEvent::ExitRequested`)时先调用 `updater.cancel_download()` 再 `manager.shutdown().await`。

## 接口契约(camelCase)

### Settings 新增字段

```ts
autoCheckUpdate: boolean; // 默认 true
```

### 类型

```ts
export interface UpdateAsset {
  name: string;
  downloadUrl: string;
  size: number;
  sha256: string | null;
}

export interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  hasUpdate: boolean;
  releaseName: string;
  releaseNotes: string;
  publishedAt: string | null;
  htmlUrl: string;
  asset: UpdateAsset | null;
}

export type UpdateStage = "downloading" | "verifying" | "ready";

export interface UpdateProgress {
  version: string;
  downloaded: number;
  total: number | null;
  speed: number;
  stage: UpdateStage;
}

export interface DownloadedUpdate {
  version: string;
  fileName: string;
  size: number;
  sha256Verified: boolean;
}

export interface InstallOutcome {
  restarted: boolean;
  message: string;
}
```

### 命令与事件

| 命令 / 事件 | 参数 | 返回 / 载荷 |
|---|---|---|
| `get_app_version` | 无 | `string` |
| `check_update` | 无 | `UpdateCheckResult` |
| `download_update` | 无 | `DownloadedUpdate` |
| `cancel_update_download` | 无 | `boolean` |
| `install_update` | 无 | `InstallOutcome` |
| `open_external_url` | `{ url: string }` | `void` |
| 事件 `update-progress` | — | `UpdateProgress` |

## 测试

- 单测:`SemVer` 解析与比较、`digest` 解析、基于 `v0.1.1` 真实资产清单的全平台匹配、URL 白名单校验、Linux `replace_appimage` 原子替换与 `0o755` 权限。
- 集成(本地 `axum`,使用 `no_proxy()` 客户端):发现新版本、已是最新与预发布过滤、404/403 错误处理、完整下载+进度事件+SHA-256 校验+二次下载命中缓存、SHA-256/大小不匹配清理 `.part`、下载中取消并支持重新下载。
