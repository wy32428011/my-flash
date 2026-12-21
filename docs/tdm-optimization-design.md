# TDM Fast 对标优化架构设计与接口契约

状态：前后端、扩展与本地桥接均已实现（部分接口字段、模块拆分与安全加固细则见 [§10 实现偏差](#10-实现偏差以实际落地代码为准)）。本文是前后端、下载引擎、本地桥接与浏览器扩展之间的统一契约；后续实现与本文不一致时，须以评审结论为准并同步更新本文。

> 本文延续 [bt-design.md](bt-design.md) 的契约风格，所有安全边界、技术栈与禁止项以仓库根目录 [AGENTS.md](../AGENTS.md) 为最高约束。

---

## 1. 背景与目标

### 1.1 能力对比

| 维度 | TDM Fast 公开能力定位 | my-flash 现状（基线 v0.1.1） | 本次优化目标 |
|---|---|---|---|
| 多线程引擎与大文件 | 最高 64 线程分段加速、断点续传、支持 HuggingFace 百 GB 级大模型 | HTTP 最高 32 线程（默认 16）、基础对半拆段、无慢段主动救援与 429 退避 | 扩展至 64 线程、增强慢段救援与写盘缓冲、补充 HuggingFace 重定向/限流/镜像/哈希优化 |
| 流媒体下载 | 网页 `m3u8` / `mpd` 视频流下载 | 仅支持 HTTP 直链与 BT/`.torrent`/`magnet:`/`thunder://` | 原生 HLS（`.m3u8`，含 AES-128 解密）与 DASH（`.mpd`）并发分片下载、续传与合并 |
| 在线视频解析 | 支持 YouTube、X (Twitter)、Bilibili、TikTok、Reddit、Vimeo、Twitch 等 1800+ 站点 | 无在线视频解析能力 | 封装可选 `yt-dlp` / `ffmpeg` 内核管理、格式解析与任务调度 |
| 浏览器联动 | Chrome / Edge / Firefox 扩展，经 `127.0.0.1` 嗅探网页视频/音频/文件与悬浮按钮 | 仅有桌面剪贴板轮询监听（1.2s）与单实例命令行参数转发 | `127.0.0.1` 本地回环 HTTP 桥接（强制 Token 鉴权 + Origin 防护）与 MV3 浏览器扩展 |
| 文件管理与体验 | 探测/切段/拉取/合并校验完整链路 | 基础任务列表、搜索、回收站；无分类归档、无哈希校验、无分段可视化、无批量勾选操作 | 自动分类归档、SHA-256/MD5 校验、批量操作与分段进度可视化 UI |

### 1.2 五大优化支柱

1. **64 线程引擎与慢段救援 + HuggingFace 大模型优化**：提升并发上限至 64，引入慢段监测抢占与分段进度上报，优化百 GB 级大文件写盘缓冲、磁盘空间检查、CDN 跨主机重定向鉴权剥离、429 `Retry-After` 退避及可选镜像基址。
2. **原生 HLS / DASH 多线程流媒体与 AES-128 解密**：独立 `engine/stream/` 模块，支持 Master/Media Playlist、MPD XML（`SegmentTemplate` / `SegmentList` / `SegmentBase`）、纯 Rust `AES-128-CBC` 解密、分片续传与 TS 拼接 / `ffmpeg -c copy` 混流（明确拒绝 DRM 流）。
3. **`yt-dlp` / `ffmpeg` 在线视频解析内核管理**：独立 `engine/media.rs` 模块，自动探测应用数据目录 `tools/` 与系统 `PATH`，支持安全子进程调用、格式预览、进度解析、任务取消杀进程与按需官方内核安装。
4. **本地回环 HTTP 桥接与 MV3 浏览器扩展**：`services/bridge.rs` 基于 `axum` 仅监听 `127.0.0.1`，通过 `X-MyFlash-Token` 常量时间校验与 `Origin` 黑名单防 CSRF，配合 `extension/`（Chrome/Edge 兼容 Firefox MV3）实现资源嗅探、Cookie 接管与 `<video>` 悬浮按钮。
5. **分类归档 + SHA-256 / MD5 校验 + 批量管理与可视化 UI**：按文件扩展名与类型自动分类（含 `model` 大模型分类），下载后流式校验 SHA-256/MD5，前端新增分类筛选、批量操作栏、分段进度条、多模式新建弹窗及工具/桥接设置页。

### 1.3 严格遵循的约束与“明确不做”

遵循 `AGENTS.md` 原则，本次优化**明确不做**：

- 付费会员、加速通道、注册码/授权墙或商业推广；
- P2P 资源共享网络、云盘离线或上传浏览记录/遥测数据；
- 广告、弹窗推荐或静默捆绑第三方软件；
- 下载完成后自动执行任何用户文件；
- 绕过 DRM（Widevine/FairPlay/PlayReady/`SAMPLE-AES`）、付费墙、验证码或站点访问控制；
- 使用迅雷或 TDM 的商标、Logo、图标、配色素材或文案（品牌名统一为 `my-flash`，原创视觉）。

架构边界约束保持不变：

- `src-tauri/src/engine/` **严禁依赖 `tauri` crate**，仅通过 `EmitFn` / channel 向外上报事件；
- `src-tauri/src/commands/mod.rs` 保持薄层，只做反序列化、参数校验转发与错误转换；
- `src-tauri/tauri.conf.json` 的严格 CSP **无需放宽** `connect-src` 来访问 `http://127.0.0.1:*`（桥接服务只供浏览器扩展通信，前端仍走 Tauri IPC）。

---

## 2. Cargo 依赖变更清单

所有新增/提升依赖**全部复用现有 `src-tauri/Cargo.lock` 中已存在的版本**，不引入锁文件外的新 crate，也不升级无关依赖。

| Crate | 版本 | 变更方式 | `Cargo.toml` 位置与 Features | 用途 |
|---|---|---|---|---|
| `axum` | `0.8.9` | 从 `[dev-dependencies]` 提升 | `[dependencies]`：`axum = "0.8.9"` | `127.0.0.1` 本地回环 HTTP 桥接服务（测试继续复用） |
| `sha2` | `0.11.1` | 从 `[dev-dependencies]` 提升 | `[dependencies]`：`sha2 = "0.11.1"` | 下载完成后的 SHA-256 流式校验与工具包校验 |
| `hex` | `0.4.3` | 新增直接依赖（复用锁文件） | `[dependencies]`：`hex = "0.4.3"` | SHA-256/MD5 摘要、`bridge_token` 与 AES-128 密钥/IV 十六进制编解码 |
| `getrandom` | `0.4.3` | 新增直接依赖（复用锁文件） | `[dependencies]`：`getrandom = "0.4.3"` | CSPRNG 生成随机 `bridge_token`（16 字节 / 32 位小写 hex；及可选的内存态 `headerRef` 句柄） |
| `quick-xml` | `0.42.0` | 新增直接依赖（复用锁文件） | `[dependencies]`：`quick-xml = "0.42.0"` | DASH `.mpd` XML 清单解析 |
| `tokio` | `1.54.1` | 扩展 features | `features = ["rt-multi-thread", "macros", "fs", "io-util", "time", "sync", "net", "process"]` | 新增 `net`（桥接 `TcpListener`）与 `process`（`yt-dlp`/`ffmpeg` 异步子进程） |

补充说明：

- `Cargo.lock` 中当前**不存在** `aes`、`cbc`、`md-5` 等 crate。为严格保持零锁文件扩张，HLS `AES-128-CBC` 解密（FIPS 197 + PKCS#7 去填充）与 `MD5` 校验（RFC 1321）在 `src-tauri/src/engine/` 内采用纯 Rust 自包含实现，并通过标准测试向量覆盖；后续若拟改用外部密码学 crate，须单独评审并更新 `Cargo.lock`。
- `axum` 与 `sha2` 移至 `[dependencies]` 后可从 `[dev-dependencies]` 移除（`tempfile = "3.27.0"` 仍保留在 `[dev-dependencies]`）。
- `engine/` 仍不得依赖 `tauri`；`axum` 路由与服务封装放在 `src-tauri/src/services/bridge.rs`。

---

## 3. SQLite 表结构升级与数据结构

### 3.1 `tasks` 表增量迁移（`engine/db.rs`）

沿用现有 `migrate()` 模式：启动时执行 `PRAGMA table_info(tasks)` 检测缺失列后按顺序 `ALTER TABLE tasks ADD COLUMN ...`。基线表原有 20 列（`COLS` 含 19 列 + `torrent` BLOB 不在列表查询中读取），本次新增 5 列：

| 列名 | SQLite 类型与约束 | 默认值 | 说明 |
|---|---|---|---|
| `category` | `TEXT NOT NULL` | `'other'` | 任务分类：`video` / `audio` / `archive` / `program` / `document` / `model` / `other` |
| `referer` | `TEXT` | `NULL` | 非敏感来源页请求头，用于断点续传与重新下载 |
| `user_agent` | `TEXT` | `NULL` | 非敏感 UA 请求头，用于断点续传与重新下载；`NULL` 时使用客户端默认 `my-flash/<version>` |
| `expected_sha256` | `TEXT` | `NULL` | 可选 64 位小写 hex 预期 SHA-256 摘要；下载完成时若非空则自动校验 |
| `stream_meta` | `TEXT` | `NULL` | JSON 字符串，仅 `hls`（含 DASH）/ `video` 任务保存 `stream_kind`（`"hls"` / `"dash"`）、清单变体、分片状态、目标容器、是否需混流等元信息；**严禁存放 `Cookie`、`Authorization` 或敏感鉴权头** |

严禁在 `tasks` 表中增加 `cookie`、`authorization` 或 `headers_json` 等可能误存凭据的列。

### 3.2 `kind` 扩展与行为矩阵

`tasks.kind` 仅使用 4 个枚举值（Rust 常量：`KIND_HTTP`、`KIND_BT`、`KIND_HLS`、`KIND_VIDEO`）；DASH 任务统一归入 `kind = "hls"`，具体协议通过 `stream_meta.stream_kind`（`"hls"` / `"dash"`）区分：

| `kind` | 常量 | 说明 | 分段/分片续传 | 支持重命名 | 删除文件策略 |
|---|---|---|---|---|---|
| `http` | `KIND_HTTP` | 普通 HTTP/HTTPS 直链（含 `thunder://` 解出的 HTTP） | 支持 Range（1–64 线程 + 慢段救援） | 是（暂停/已完成状态） | 删除目标文件与 `.part` |
| `bt` | `KIND_BT` | `.torrent` / `magnet:` / 迅雷磁力链（见 `bt-design.md`） | librqbit 分片校验续传 | 否（返回`"BT 任务不支持重命名"`） | 按种子文件列表限量删除 |
| `hls` | `KIND_HLS` | 原生 `.m3u8` / `.mpd` 流媒体（含可选 AES-128 解密；DASH 通过 `stream_meta.stream_kind = "dash"` 区分） | 按已完成分片持久化于 `stream_meta`/临时分片目录 | 是（暂停/已完成状态） | 删除目标文件及临时分片目录 |
| `video` | `KIND_VIDEO` | 经 `yt-dlp`（可选配合 `ffmpeg`）下载的在线视频 | 依赖 `yt-dlp --continue` 续传 `.part` | 是（暂停/已完成状态） | 删除目标文件及对应 `.part`/临时文件 |

### 3.3 `Task` 结构体与序列化新增字段

`engine/db.rs` 中 `Task`（`#[serde(rename_all = "camelCase")]`）保持所有现有字段不变，新增如下字段：

| Rust 字段 | TS 字段 | 类型 | 序列化 | 说明 |
|---|---|---|---|---|
| `kind` | `kind` | `"http" \| "bt" \| "hls" \| "video"` | 是 | 扩展既有字段取值范围（仅此 4 值；DASH 归入 `"hls"`） |
| `category` | `category` | `Category` | 是 | 文件/任务分类 |
| `referer` | `referer` | `string \| null` | 是 | 非敏感请求头 |
| `user_agent` | `userAgent` | `string \| null` | 是 | 非敏感请求头 |
| `expected_sha256` | `expectedSha256` | `string \| null` | 是 | 预期 SHA-256 摘要（小写 hex） |
| `stream_meta` | — | `Option<String>` | `#[serde(skip)]` | 仅后端引擎内部调度与续传读取（含 `stream_kind`），不进入 `list_tasks` 载荷 |

`Task` 永不包含 `cookie` 或 `authorization` 字段。`COLS` 常量同步追加 `category,referer,user_agent,expected_sha256,stream_meta`。

### 3.4 `Settings` 新增字段与默认值

`Settings` 序列化为 JSON 保存在 `kv` 表 `key='settings'`，采用 `#[serde(rename_all = "camelCase", default)]` 兼容旧版配置。

> **代理约束**：`DEFAULT_PROXY` 常量（位于 `engine/db.rs`）**保持 `"http://127.0.0.1:7890"` 不变**。探测、HTTP 分段、HLS/DASH 清单与分片/密钥请求、`yt-dlp` `--proxy` 参数统一遵循设置中的 `proxy`；清空代理则回退系统代理。BT 对等连接仍仅支持 `socks5://` / `socks5h://`（HTTP 代理时 BT 直连，变更需重启应用生效）。

| Rust 字段 | TS 字段 | 类型 | 默认值 | `normalized()` 约束 / 说明 |
|---|---|---|---|---|
| `connections`（更新） | `connections` | `u32` | `16` | 夹紧范围由 `1..=32` 扩展至 **`1..=64`** |
| `max_concurrent`（保留） | `maxConcurrent` | `u32` | `3` | 夹紧范围 `1..=10` |
| `proxy`（保留） | `proxy` | `string` | `DEFAULT_PROXY`（`"http://127.0.0.1:7890"`） | 空字符串回退系统代理；非法 URL 保存时报错拒绝 |
| `auto_categorize` | `autoCategorize` | `boolean` | `false` | 默认关闭；开启时按分类自动归档至固定白名单子目录（见 5.5） |
| `hf_mirror` | `hfMirror` | `string` | `""` | 可选 HuggingFace 镜像基址；非空时仅允许 `https://` URL，用于将 `https://huggingface.co/...` 前缀重写至镜像 |
| `bridge_enabled` | `bridgeEnabled` | `boolean` | `true` | 是否启动本地回环 HTTP 桥接服务 |
| `bridge_port` | `bridgePort` | `u16` | `16800` | 仅允许非特权端口 `1024..=65535`（`clamp(1024, 65535)`），默认值 `16800` |
| `bridge_token` | `bridgeToken` | `string` | `""`（初始化自动生成） | 为空时在 `Settings::normalized()` 中使用 `getrandom::fill` 生成 16 字节（**32 位小写 hex**）随机 Token 并立即落盘；支持 `regenerate_bridge_token` 轮换；严禁写入日志 |
| `ytdlp_path` | `ytdlpPath` | `string` | `""` | 注意 `d` 为小写；空串表示自动检测 `app_data_dir/tools/` 或系统 `PATH`；非空须为存在的普通文件 |
| `ffmpeg_path` | `ffmpegPath` | `string` | `""` | 同上 |
| `theme` | `theme` | `"system" \| "light" \| "dark"` | `"system"` | 界面主题偏好；非法值在 `normalized()` 回退 `"system"` |
| `after_complete` | `afterComplete` | `"none" \| "open_folder"` | `"none"` | 下载完成后动作（默认无动作，不自动执行任何下载文件）；非法值回退 `"none"` |

> **可选增强说明**：全局“下载后自动校验”开关（如 `verifyAfterComplete`）不在本契约基线 `Settings` 内；基线行为为当单个任务设置了非空 `expectedSha256` 时下载完成后自动执行 SHA-256 校验，未设置时可通过 `verify_task_hash` 手动校验。

`save_settings` 规则：

- 保留客户端代理校验：代理地址非法时直接报错且不落盘。
- 若前端提交的 `bridgeToken` 为空，**保留当前已生成的 Token**（避免误清空导致扩展失联）；重置 Token 须显式调用 `regenerate_bridge_token`。
- 若 `bridgeEnabled` 或 `bridgePort` 发生变化，在落盘后通知桥接服务重启/停启监听；端口被占用时记录明确错误并回传前端。

---

## 4. 隐私与安全设计

### 4.1 敏感请求头（`Cookie` / `Authorization`）内存态隔离

1. **存储边界**：`Cookie` 与 `Authorization` 仅存放在 `Manager` 内存态结构体中：
   - 任务级：`sensitive_headers: Mutex<HashMap<i64, SensitiveHeaders>>`（随任务完成、彻底删除或应用退出即时清除）；
   - 桥接弹窗暂存（`openDialog: true`）：优先通过可选的内存态一次性票据 `headerRef`（`pending_headers: Mutex<HashMap<String, (SensitiveHeaders, Instant)>>`，TTL 10 分钟）避免明文经 WebView IPC；若当前桥接尚未实现 `headerRef` 票据层，则直接通过内存暂存或仅在 `bridge-new-task` 事件中透传以预填新建弹窗，严禁写入数据库或日志。
2. **禁止落库**：严禁写入 SQLite（`tasks` / `kv` / `stream_meta`）或 `.part` / 临时状态文件。
3. **禁止记日志**：`SensitiveHeaders` 手写 `std::fmt::Debug`，对 `cookie` 与 `authorization` 统一输出 `"[REDACTED]"`；`tracing` 记录 URL 前须经 `redact_url()` 脱敏（去除 userinfo `user:pass@` 与常见鉴权查询参数如 `token`、`access_token`、`sig`、`signature`、`X-Amz-Signature`、`X-Amz-Credential`、`X-Amz-Security-Token`、`Expires`）。
4. **禁止回传**：绝不出现在 `Task` 序列化、`task-progress` / `task-updated` 事件 payload 或 HTTP 桥接响应体中（`bridge-new-task` 若启用 `headerRef` 则同样不含明文敏感头）。
5. **非敏感头处理**：`referer` 与 `user_agent` 可落盘，用于重启后的断点续传与重新下载。应用重启后若原任务因缺乏内存态 `Cookie` 返回 `401` / `403`，任务进入 `error` 并提示“授权信息已过期，请从浏览器重新发送任务”，不静默重试或伪造鉴权头。

### 4.2 跨主机重定向防泄露

- 下载/探测/HLS/DASH 发起请求时**不得**使用无条件全局附带敏感头的客户端配置。
- 将 `build_client` 与请求执行封装为支持**安全同源重定向**的策略：
  - 最大跳数上限 `10`；
  - 仅允许 `http` / `https` 目标，**严禁 `https://` 降级重定向至 `http://`**；
  - 比较初始请求与跳转目标的 `(scheme, host, effective_port)`：
    - **同源**：保留 `Cookie` 与 `Authorization`；
    - **跨主机 / 跨端口 / 跨协议**（典型场景：`huggingface.co/resolve/...` 跳转至 S3 / CloudFront / Xet 预签名地址）：**强制剥离 `Cookie` 与 `Authorization`**，仅保留非敏感头（如 `User-Agent`、`Range`），同时防止凭据泄露并避免对象存储因携带多余 `Authorization` 返回 `400`。
- 禁止为“方便”关闭 TLS 证书校验（始终使用 `rustls` 默认证书校验）。

### 4.3 本地回环 HTTP 桥接安全（`services/bridge.rs`）

1. **绑定地址**：硬编码 `127.0.0.1:<bridgePort>`（IPv4 loopback），禁止 `0.0.0.0`、`[::]` 或任何非回环地址。
2. **Token 鉴权**：
   - 仅 `GET /api/v1/ping` 豁免 Token，且只返回 `{ ok, app, version }` 非敏感字段；
   - 其余所有端点强制校验 `X-MyFlash-Token` 请求头；
   - 采用**常量时间字节比较**（`constant_time_eq(a, b)`：长度校验后逐字节 `diff |= x ^ y`，全量遍历不早退），若服务端 `bridgeToken` 为空则一律返回 `401 Unauthorized`。
3. **Origin 防护（防网页 CSRF / 伪造调用）**：
   - 中间件检查 `Origin` 请求头；**任何以 `http://` 或 `https://` 开头的 `Origin` 一律拒绝并返回 `403 Forbidden`**（同时覆盖 `OPTIONS` 预检请求）；
   - 允许无 `Origin`（如原生客户端/自动化测试）或浏览器扩展源（`chrome-extension://`、`moz-extension://`、`safari-web-extension://`）；
   - **禁止**返回 `Access-Control-Allow-Origin: *`；仅当请求 `Origin` 命中上述扩展协议白名单时精确回显该 `Origin` 并附带 `Vary: Origin`、`Access-Control-Allow-Headers: Content-Type, X-MyFlash-Token`、`Access-Control-Allow-Methods: GET, POST, OPTIONS`。
4. **载荷与输入防护**：
   - 请求体上限 `64 KiB`（`DefaultBodyLimit::max(64 * 1024)`），超限返回 `413 Payload Too Large`；
   - 所有 URL 须经 `links::normalize_link` / `probe::validate_url` scheme 白名单（拒绝 `file://`、`javascript:`、`data:` 等）；
   - 可选 `fileName` 须经 `filename::sanitize` 净化，禁止路径穿越。

### 4.4 `yt-dlp` / `ffmpeg` 子进程安全（`engine/media.rs`）

1. **禁止 Shell**：严禁调用 `sh -c`、`cmd /C`、PowerShell 或拼接命令行字符串；全部使用 `tokio::process::Command::new(bin_path)` 并逐项 `.arg(...)` 传参。
2. **参数结束符 `--`**：所有用户可控 URL 在传入 `yt-dlp` 前**强制放置 `"--"`**（例如 `["--dump-single-json", "--no-warnings", "--ignore-config", "--no-exec", "--", url]`），杜绝以 `-` 开头的 URL 被解析为选项注入（如 `--exec`）。
3. **安全参数固化**：`yt-dlp` 始终附加 `--ignore-config` 与 `--no-exec`；解析阶段附加 `--no-playlist` 与超时控制（如 60 秒）；下载阶段仅允许输出到用户选定且已校验的下载目录内。
4. **生命周期回收**：所有子进程必须设置 `.kill_on_drop(true)`，并在下载循环中 `tokio::select!` 监听 `CancellationToken`，收到暂停/取消/退出信号时立即 `child.kill().await` 并回收句柄，禁止泄漏孤儿进程。
5. **敏感头传递**：若任务需传递 `Cookie`/`Authorization` 给 `yt-dlp`，严禁直接写入进程命令行参数（避免 `ps`/任务管理器暴露）：可通过应用数据目录临时目录内权限受限（Unix `0600`）的临时 header/cookie 文件传递并在子进程 `Drop` 时立即删除（不写入下载目录、不打印内容）；无敏感头时不创建临时文件。
6. **内核来源校验**：按需触发的 `install_tool` 仅从官方 `https://` 发布地址下载，下载完成强制校验预期 SHA-256，校验失败立即删除临时文件且不覆盖既有工具；安装路径严格限定在 `app_data_dir/tools/` 内。

---

## 5. 五大优化支柱核心设计

### 5.1 64 线程引擎与慢段救援 + HuggingFace 大模型优化

- **连接上限**：`engine/download.rs` 的 `MAX_CONNECTIONS` 由 `32` 提升至 `64`；`Settings::connections` 范围 `1..=64`（默认 `16`）；`probe::build_client` 保持 `http1_only()` 并将 `pool_max_idle_per_host` 提升至 `128`。
- **慢段救援（Work-Stealing + Slow-Tail Rescue）**：
  - 保留原有“空闲连接先领未认领段，否则对半拆分剩余 ≥ `MIN_STEAL`（`2 MiB`）最多的段”；
  - 新增**分段速率统计**：为每个 `Seg` 记录瞬时/滑动窗口字节速率与是否活跃状态，周期性随 `Progress` 输出 `segments: Vec<SegmentProgress>`（最多 64 项，若内部拆段超过 64 则按相邻区间合并采样上报以控制 IPC 体积）；
  - 当检测到某段长期卡顿/速度显著低于任务平均速率（如连续 3s 低于均值 20% 且剩余 ≥ `MIN_STEAL`）且有空闲 worker 或尾部只剩少数慢连接时，优先对该段执行对半拆分或触发安全重连（切换新连接池条目从断点续拉）。
- **HuggingFace 大模型优化**：
  - 写入缓冲由 `256 KiB` 调整为按文件大小自适应（大文件 ≥ 1 GiB 使用 `1 MiB` 写缓冲，其余 `256 KiB`），降低随机写系统调用次数；进度落盘维持 ≤ 1s 或 ≥ 1 MiB 节流；
  - `set_len` 预分配大文件前检查可用磁盘空间（可选：无法读取时放行并捕获 ENOSPC 错误转为友好中文文案）；
  - 兼容 HuggingFace LFS 响应头：`x-linked-etag` 作为 ETag 回退参考，若检测到合法 64 位 SHA-256 格式（且用户未手动指定 `expectedSha256`）可在探测结果中返回提示；
  - 针对 HTTP `429 Too Many Requests` 解析 `Retry-After` 响应头（秒数，夹紧 `1..=60` 秒）进行退避重试；
  - 可选 `hfMirror` 配置：仅当用户显式配置 `https://` 镜像基址且链接主机为 `huggingface.co` 时，在探测/请求时重写基址（保留原路径与查询参数），失败不静默跳过校验。

### 5.2 原生 HLS / DASH 多线程流媒体与 AES-128 解密

模块路径：`src-tauri/src/engine/stream/`（`mod.rs`、`hls.rs`、`dash.rs`、`aes128.rs`），不依赖 `tauri`。

- **HLS（`.m3u8`）**：
  - Master Playlist 解析 `#EXT-X-STREAM-INF`（`BANDWIDTH`、`RESOLUTION`、`CODECS`、`AUDIO`）与 `#EXT-X-MEDIA` 独立音轨，返回 `StreamInfo` 供用户选清晰度；
  - Media Playlist 解析 `#EXTINF`、`#EXT-X-MAP`（fMP4 init segment）、`#EXT-X-BYTERANGE`、`#EXT-X-MEDIA-SEQUENCE`、`#EXT-X-KEY`；
  - 支持 `METHOD=NONE` 与 `METHOD=AES-128`（纯 Rust FIPS 197 + CBC + PKCS#7 去填充）；无显式 `IV` 时按 128-bit 大端 `media_sequence` 推导；遇 `SAMPLE-AES` 或 DRM 相关 `KEYFORMAT` 立即拒绝并报错“不支持受 DRM 保护的流媒体”；
  - 密钥与分片 URI 全部通过 `validate_url`（拒绝 `file://`、跨主机剥离敏感头）。
- **DASH（`.mpd`）**：
  - 基于 `quick-xml = "0.42.0"` 解析 MPD XML；
  - 支持 `SegmentTemplate`（变量替换 `$RepresentationID$`、`$Number$`、`$Time$`、`$Bandwidth$` 与 `%0Nd` 格式化，含 `SegmentTimeline`）、`SegmentList` 与 `SegmentBase`（`Range` 字节区间）；
  - 提取视频/音频 `Representation` 为 `StreamVariant[]`，标明 `hasAudio` 与 `requiresMerge`。
- **并发调度与合并**：
  - 分片写入 `<dest>.mfsegs/` 临时目录，按 `connections`（上限受 `Settings::connections` 控制，建议对流媒体默认夹紧避免打爆 CDN）并发拉取，接入全局令牌桶限速与 `CancellationToken`；
  - `stream_meta` 记录已完成分片位图/索引，暂停与崩溃恢复后跳过已校验分片；
  - 合并阶段上报 `stage: "merging"`：纯 TS 单轨按顺序流式拼接到 `.part` 后原子重命名为 `<dest>`；fMP4 初始化段拼接或音视频分离轨调用 `ffmpeg -y -i <video> -i <audio> -c copy -movflags +faststart <out>` 无损混流（无 `ffmpeg` 时在 `inspect_stream` 提前通过 `requiresMerge` 与 `ffmpegAvailable` 告警提示）。

### 5.3 `yt-dlp` / `ffmpeg` 在线视频解析内核管理

模块路径：`src-tauri/src/engine/media.rs`（不依赖 `tauri`）。

- **查找顺序**：`settings.ytdlp_path` / `settings.ffmpeg_path` → `app_data_dir/tools/` → 系统 `PATH`。
- **状态检测**：异步调用 `--version`（`yt-dlp`）与 `-version`（`ffmpeg`），返回 `ToolStatus`。
- **解析（`inspect_media`）**：使用 `--dump-single-json --no-warnings --ignore-config --no-exec --no-playlist`（若配置代理则传 `--proxy`）提取标题、时长、缩略图、站点名与 `MediaFormat[]`。
- **下载（`add_media`）**：任务以 `kind = "video"`（`KIND_VIDEO`）入队，调度器执行 `yt-dlp` 并实时解析标准输出进度行（通过 `--progress-template` 或 `--newline`），映射为 `Event::Progress`；支持 `--limit-rate` 对接全局限速、`--continue` 续传、`--ffmpeg-location` 指定混流工具；`yt-dlp` 缺失时返回明确中文引导错误。

### 5.4 本地回环 HTTP 桥接与 MV3 浏览器扩展

- **服务端**：`src-tauri/src/services/bridge.rs`，由 `lib.rs` 在 `setup` 中按 `settings.bridgeEnabled` 启动；退出时经 `CancellationToken` 优雅关闭 `axum::serve`。
- **扩展端**：`extension/`（Manifest V3，兼容 Chrome/Edge 及 Firefox MV3），遵循 Wave 1 `extension-dev` 约定：
  - 监听 `webRequest` 嗅探 `.m3u8` / `.mpd` / 视频 / 音频 / 压缩包 / AI 大模型（`gguf`/`safetensors`/`onnx`/`pt`/`bin`）；
  - `downloads.onCreated` 自动接管时通过 `chrome.cookies.getAll({ url })` 获取站点 Cookie 并随 `referer`/`userAgent` 发往 `/api/v1/tasks`；**仅在桌面端返回 `2xx` 后取消浏览器默认下载，桌面端离线或报错时无感放行**；
  - 视频页 `<video>` 悬浮按钮与右键菜单支持“使用 my-flash 下载/解析”。
- **弹窗联动**：扩展发送 `openDialog: true`（或需选择清晰度的 `stream`/`video`）时，后端将敏感头暂存内存（可选生成 `headerRef` 票据，或直接由桥接在内存/`bridge-new-task` 事件携带，不落库不记日志）并唤醒主窗口预填对应标签页。

### 5.5 分类归档 + SHA-256 / MD5 校验 + 批量管理与可视化 UI

- **自动分类映射（白名单固定子目录）**：

| `Category` | 中文标签 | 默认归档子目录 | 典型扩展名 / 来源 |
|---|---|---|---|
| `video` | 视频 | `videos` | `mp4`, `mkv`, `webm`, `mov`, `avi`, `flv`, `wmv`, `ts`；`hls`（含 DASH）/`video` 任务默认归类 |
| `audio` | 音频 | `audio` | `mp3`, `flac`, `wav`, `m4a`, `aac`, `ogg`, `opus` |
| `archive` | 压缩包 | `archives` | `zip`, `rar`, `7z`, `tar`, `gz`, `bz2`, `xz`, `zst`, `iso` |
| `program` | 程序 | `programs` | `exe`, `msi`, `dmg`, `pkg`, `deb`, `rpm`, `AppImage`, `apk` |
| `document` | 文档 | `documents` | `pdf`, `doc`, `docx`, `xls`, `xlsx`, `ppt`, `pptx`, `epub`, `txt`, `md` |
| `model` | AI 模型 | `models` | `gguf`, `safetensors`, `onnx`, `pt`, `pth`, `ckpt`, `mlx`, `bin`（且 URL 含 `huggingface.co` 或用户指定） |
| `other` | 其他 | ``（保留根下载目录） | 未命中以上规则的文件 |

  归档子目录名由 Rust 枚举硬编码映射（拒绝任意外部路径拼接），仅在 `autoCategorize` 开启（默认 `false`）且用户未显式覆盖单任务目录时追加。

- **哈希校验（`engine/hash.rs`）**：
  - 流式分块读取目标文件计算 `sha256`（`sha2 = "0.11.1"`）或 `md5`（纯 Rust RFC 1321），避免大文件（百 GB 大模型）OOM；
  - 若任务存在非空 `expectedSha256`，下载完成后先置 `stage: "verifying"` 校验再完成落态；若摘要不一致，保留已下载文件并置状态 `error`（错误文案：`"SHA-256 校验失败: 期望 <expected>, 实际 <actual>"`），绝不静默放行或删文件。
- **前端可视化与批量操作**：
  - `src/stores/tasks.ts` 保持高频 `live` 数据与元数据分离，扩展 `Live` 结构存储 `segments` / `segmentDone` / `segmentTotal` / `stage`；
  - 侧边栏新增分类筛选入口，顶部/底部增加多选批量操作栏（批量暂停/继续/恢复/删除）；
  - 任务行展开或悬浮展示 64 段可视化进度条；
  - 新建任务弹窗支持直链 / BT / 流媒体（`.m3u8`/`.mpd`）/ 在线视频（`yt-dlp`）自动识别与清晰度选择，并消费 `bridge-new-task` 事件（若启用 `headerRef` 则回传票据，否则透传内存态敏感头）；
  - 设置页新增：64 线程滑块、自动分类归档开关、主题切换（跟随系统/亮/暗）、完成后动作（无/打开目录）、本地桥接开关/端口/Token（查看、复制、重置）、`yt-dlp`/`ffmpeg` 状态检测与自定义路径、HuggingFace 镜像配置。

---

## 6. Tauri 命令、事件与 TypeScript 接口契约

> 当前 `tauri-specta` 尚未接入，所有 TS 类型仍维护在 `src/lib/api.ts`，严格遵守 `strict: true` 与禁止 `any`。

### 6.1 完整 TypeScript 接口定义

以下为本次新增的 12 个核心接口/类型定义：

```ts
export type Category =
  | "video"
  | "audio"
  | "archive"
  | "program"
  | "document"
  | "model"
  | "other";

export type HashAlgorithm = "sha256" | "md5";

/**
 * 请求头上下文。
 * 注意: `cookie` 与 `authorization` 仅存后端 Manager 内存态,不落库、不记日志、不回传 Task/HTTP 响应;
 * 若桥接启用一次性票据机制,来自 `bridge-new-task` 的任务可传 `headerRef` 由后端一次性消费。
 */
export interface HttpHeaders {
  referer?: string | null;
  userAgent?: string | null;
  cookie?: string | null;
  authorization?: string | null;
  /** 可选:桥接下发敏感头时生成的临时内存态句柄(一次性消费,TTL 10 分钟;未实现时由桥接直接通过内存或事件携带) */
  headerRef?: string | null;
}

export interface SegmentProgress {
  /** 闭区间起始字节偏移 */
  start: number;
  /** 闭区间结束字节偏移 */
  end: number;
  /** 该段已落盘字节数 */
  downloaded: number;
  /** 该段当前平滑速度 B/s */
  speed: number;
  /** 当前是否有 worker 正在拉取该段 */
  active: boolean;
}

export interface HashVerifyResult {
  taskId: number;
  algorithm: HashAlgorithm;
  /** 计算得到的实际小写 hex 摘要 */
  actual: string;
  /** 传入或任务预存的预期小写 hex 摘要 */
  expected: string | null;
  /** 未提供 expected 时为 null */
  matched: boolean | null;
  /** 校验耗费字节数 */
  bytes: number;
  /** 校验耗时(毫秒) */
  elapsedMs: number;
}

export interface StreamVariant {
  id: string;
  label: string;
  bandwidth: number | null;
  width: number | null;
  height: number | null;
  frameRate: number | null;
  codecs: string | null;
  /** 变体对应的视频播放列表或 Representation 标识 */
  url: string;
  /** 关联的独立音轨 URL(DASH 音视频分离或 HLS EXT-X-MEDIA 时提供) */
  audioUrl: string | null;
  /** 是否包含音频轨 */
  hasAudio: boolean;
  /** 是否需要 ffmpeg 混流输出 */
  requiresMerge: boolean;
  /** 输出容器扩展名,如 "mp4" / "ts" / "mkv" */
  container: string;
}

export interface StreamInfo {
  protocol: "hls" | "dash";
  url: string;
  title: string;
  durationSec: number | null;
  /** 是否检测到 AES-128 加密 */
  encrypted: boolean;
  /** 检测到不支持的 DRM 标记时为 true(后端 add_stream 将拒绝) */
  drmProtected: boolean;
  /** 若需混流,当前环境是否检测到可用 ffmpeg */
  ffmpegAvailable: boolean;
  variants: StreamVariant[];
}

export interface AddStreamReq {
  url: string;
  variantId: string;
  dir?: string;
  fileName?: string;
  connections?: number;
  category?: Category;
  headers?: HttpHeaders;
}

export interface MediaFormat {
  formatId: string;
  ext: string;
  resolution: string | null;
  width: number | null;
  height: number | null;
  fps: number | null;
  vcodec: string | null;
  acodec: string | null;
  fileSize: number | null;
  tbr: number | null;
  hasVideo: boolean;
  hasAudio: boolean;
  note: string | null;
}

export interface MediaInfo {
  url: string;
  title: string;
  extractor: string;
  durationSec: number | null;
  thumbnail: string | null;
  ffmpegAvailable: boolean;
  formats: MediaFormat[];
}

export interface AddMediaReq {
  url: string;
  /** 格式选择器,如 "bv*+ba/b" 或具体 formatId */
  formatId: string;
  dir?: string;
  fileName?: string;
  /** 目标混流容器,如 "mp4" / "mkv" / "mp3" */
  container?: string;
  category?: Category;
  headers?: HttpHeaders;
}

export interface ToolStatus {
  ytDlp: {
    available: boolean;
    version: string | null;
    path: string | null;
  };
  ffmpeg: {
    available: boolean;
    version: string | null;
    path: string | null;
  };
}
```

既有类型的增量更新：

```ts
export type TaskKind = "http" | "bt" | "hls" | "video";

export interface Task {
  id: number;
  kind: TaskKind;
  url: string;
  infoHash: string | null;
  fileName: string;
  dir: string;
  category: Category;
  size: number | null;
  downloaded: number;
  uploaded: number;
  status: TaskStatus;
  error: string | null;
  referer: string | null;
  userAgent: string | null;
  expectedSha256: string | null;
  connections: number;
  trashed: boolean;
  createdAt: number;
  completedAt: number | null;
}

export interface Settings {
  downloadDir: string;
  maxConcurrent: number;
  /** 范围 1..=64,默认 16 */
  connections: number;
  speedLimitKb: number;
  /** 默认 http://127.0.0.1:7890;清空回退系统代理 */
  proxy: string;
  clipboardWatch: boolean;
  closeToTray: boolean;
  seedAfterComplete: boolean;
  /** 默认 false */
  autoCategorize: boolean;
  /** 默认 "" */
  hfMirror: string;
  /** 默认 true */
  bridgeEnabled: boolean;
  /** 默认 16800,clamp 1024..=65535 */
  bridgePort: number;
  /** 为空时 normalized() 使用 getrandom::fill 生成 32 位小写 hex */
  bridgeToken: string;
  /** 默认 "" (注意小写 d) */
  ytdlpPath: string;
  /** 默认 "" */
  ffmpegPath: string;
  /** 默认 "system" */
  theme: "system" | "light" | "dark";
  /** 默认 "none" */
  afterComplete: "none" | "open_folder";
}

export interface Probe {
  url: string;
  size: number | null;
  acceptRanges: boolean;
  etag: string | null;
  fileName: string;
  category: Category;
  /** 服务器响应头提供的参考 SHA-256(如 HuggingFace LFS 元信息),仅供参考 */
  suggestedSha256?: string | null;
}

export interface NewItem {
  url: string;
  dir?: string;
  fileName?: string;
  connections?: number;
  category?: Category;
  expectedSha256?: string | null;
  headers?: HttpHeaders;
}
```

### 6.2 新增与更新的 Tauri 命令

#### 更新的命令

| 命令名 | Rust 签名（`commands/mod.rs`） | 变更说明 |
|---|---|---|
| `probe_url` | `async fn probe_url(state, url: String, headers: Option<HttpHeaders>) -> CmdResult<Probe>` | 新增可选 `headers`（兼容省略），返回新增 `category` 与 `suggestedSha256?` |
| `add_tasks` | `async fn add_tasks(state, items: Vec<NewItem>) -> CmdResult<Vec<AddResult>>` | `NewItem` 支持 `category`、`expectedSha256`、`headers`；`connections` 范围放宽至 `1..=64` |
| `save_settings` | `fn save_settings(state, settings: Settings) -> CmdResult<Settings>` | 校验 `connections`（`1..=64`）、`bridgePort`（`1024..=65535`）、`hfMirror`（仅 `https://`）、工具路径；`bridgeToken` 留空则保留原值；触发桥接热重载 |

#### 新增的命令

| 命令名 | Rust 签名（`commands/mod.rs`） | 说明 |
|---|---|---|
| `verify_task_hash` | `async fn verify_task_hash(state, id: i64, algorithm: HashAlgorithm, expected: Option<String>) -> CmdResult<HashVerifyResult>` | 对已完成任务的磁盘文件流式计算 SHA-256 或 MD5（禁止接受前端任意文件路径） |
| `inspect_stream` | `async fn inspect_stream(state, url: String, headers: Option<HttpHeaders>) -> CmdResult<StreamInfo>` | 解析 `.m3u8` / `.mpd` 清单，检测加密与 DRM 标记 |
| `add_stream` | `async fn add_stream(state, req: AddStreamReq) -> CmdResult<Task>` | 创建 `kind = "hls"`（`KIND_HLS`）流媒体任务并入队（DASH 通过 `stream_meta.stream_kind = "dash"` 区分；敏感头仅存内存） |
| `inspect_media` | `async fn inspect_media(state, url: String, headers: Option<HttpHeaders>) -> CmdResult<MediaInfo>` | 调用 `yt-dlp` 解析在线视频元数据与格式列表 |
| `add_media` | `async fn add_media(state, req: AddMediaReq) -> CmdResult<Task>` | 创建 `kind = "video"`（`KIND_VIDEO`）在线视频任务并入队 |
| `get_tool_status` | `fn get_tool_status(state) -> CmdResult<ToolStatus>` | 检测 `yt-dlp` 与 `ffmpeg` 可用性、版本与路径 |
| `install_tool` | `async fn install_tool(state, name: String) -> CmdResult<ToolStatus>` | `name` 仅允许 `"yt-dlp"` / `"ffmpeg"`；仅从官方 HTTPS 发布源下载并校验 SHA-256 后写入 `app_data_dir/tools/` |
| `regenerate_bridge_token` | `fn regenerate_bridge_token(state) -> CmdResult<String>` | 使用 `getrandom::fill` 重新生成 16 字节（32 位小写 hex）Token 并立即生效、落盘返回；仅返回新 Token 字符串（注：内部 `Manager::regenerate_bridge_token` 返回 `Result<Settings>`，命令层收敛为 `CmdResult<String>` 以避免覆盖前端设置页未保存字段） |
| `batch_pause` | `async fn batch_pause(state, ids: Vec<i64>) -> CmdResult<()>` | 批量暂停指定任务 |
| `batch_resume` | `async fn batch_resume(state, ids: Vec<i64>) -> CmdResult<()>` | 批量继续/重试指定任务并触发一次调度 |
| `batch_remove` | `async fn batch_remove(state, ids: Vec<i64>, delete_file: bool) -> CmdResult<()>` | 批量移入回收站或彻底删除 |
| `batch_restore` | `fn batch_restore(state, ids: Vec<i64>) -> CmdResult<()>` | 批量从回收站恢复 |

错误文案补充约定：

- 流媒体 DRM：`不支持受 DRM 保护的流媒体`
- 缺少 `yt-dlp`：`未检测到 yt-dlp，请在设置页配置路径或安装解析内核`
- 缺少 `ffmpeg`（需混流时）：`该清晰度需要 ffmpeg 合并音视频，请先在设置页配置或安装 ffmpeg`
- 校验不匹配：`SHA-256 校验失败: 期望 <expected>, 实际 <actual>`（或 `MD5 校验失败: ...`）
- `headerRef` 失效/过期（若启用）：`浏览器授权上下文已过期，请重新从扩展发送任务`
- 非法工具名：`不支持的工具名称`

### 6.3 新增与更新的 Tauri 事件

#### `task-progress`（更新）

保持原有节流频率（≤ 4 次/秒，后端 250ms ticker + 前端 `requestAnimationFrame` 合并）及所有现有字段，新增可选扩展字段：

```ts
export type ProgressStage = "downloading" | "decrypting" | "merging" | "verifying";

export interface ProgressEvent {
  id: number;
  downloaded: number;
  speed: number;
  /** BT 任务:已连接对等节点数 */
  peers?: number;
  /** BT 任务:上传速度 B/s */
  upSpeed?: number;
  /** BT 任务:累计已上传字节 */
  uploaded?: number;
  /** HTTP 多段下载:各分段实时进度(最多 64 项) */
  segments?: SegmentProgress[];
  /** 流媒体任务:已完成分片数 */
  segmentDone?: number;
  /** 流媒体任务:总分片数 */
  segmentTotal?: number;
  /** 当前处理阶段(流媒体解密/合并、自动哈希校验时提供) */
  stage?: ProgressStage;
}
```

#### `bridge-new-task`（新增）

当浏览器扩展调用 `POST /api/v1/tasks` 且 `openDialog: true`（或需用户在弹窗选择清晰度的 `stream` / `video` 模式）时，后端唤醒主窗口并发送：

```ts
export interface BridgeNewTaskEvent {
  url: string;
  fileName?: string | null;
  referer?: string | null;
  userAgent?: string | null;
  mode: "auto" | "stream" | "video";
  /**
   * 可选:内存态敏感头句柄(启用一次性票据时存在,不含明文 Cookie/Authorization)。
   * 若尚未实现 `headerRef` 票据层,桥接可直接通过内存暂存或事件携带(不落库、不记日志)。
   */
  headerRef?: string | null;
}
```

前端收到 `bridge-new-task` 后打开新建任务弹窗，根据 `mode` 自动切至对应标签页（直链 / 流媒体解析 / 在线视频解析）；若事件带 `headerRef`，调用后续 `probe_url` / `inspect_stream` / `inspect_media` / `add_tasks` / `add_stream` / `add_media` 时将其放入 `headers.headerRef` 回传。

---

## 7. 浏览器扩展 HTTP 桥接 API 契约

- 监听地址：`http://127.0.0.1:<port>`（默认端口 `16800`，随 `Settings.bridgePort` 配置）。
- 鉴权请求头：`X-MyFlash-Token: <bridgeToken>`（除 `/api/v1/ping` 外强制校验，常量时间比对）。
- Origin 策略：拒绝任何 `http://` / `https://` `Origin`（返回 `403 Forbidden`）；仅允许无 `Origin` 或浏览器扩展协议源（`chrome-extension://`、`moz-extension://`、`safari-web-extension://`）。
- 统一错误响应体：`{ "error": "<中文错误消息>" }`。
- 常见状态码：`200 OK`、`201 Created`、`202 Accepted`、`400 Bad Request`、`401 Unauthorized`、`403 Forbidden`、`413 Payload Too Large`、`500 Internal Server Error`。

### 7.1 `GET /api/v1/ping`

- **鉴权**：不需要 `X-MyFlash-Token`（用于扩展连通性探测与端口存活检查）。
- **响应 `200 OK`**：

```json
{
  "ok": true,
  "app": "my-flash",
  "version": "0.1.1"
}
```

### 7.2 `GET /api/v1/status`

- **鉴权**：必需 `X-MyFlash-Token`。
- **响应 `200 OK`**：

```json
{
  "ok": true,
  "version": "0.1.1",
  "downloading": 2,
  "queued": 1,
  "totalSpeed": 12582912,
  "bridgePort": 16800,
  "tools": {
    "ytDlp": true,
    "ffmpeg": true
  }
}
```

### 7.3 `POST /api/v1/tasks`

- **鉴权**：必需 `X-MyFlash-Token`。
- **请求体**（`Content-Type: application/json`，上限 `64 KiB`）：

```json
{
  "url": "https://example.com/file.zip",
  "fileName": "file.zip",
  "referer": "https://example.com/",
  "userAgent": "Mozilla/5.0 ...",
  "cookie": "session=...",
  "authorization": "Bearer ...",
  "mode": "auto",
  "openDialog": true,
  "category": "archive",
  "expectedSha256": null
}
```

字段说明：

- `url`：必填，须通过 `http` / `https` / `magnet` / `thunder` scheme 白名单；
- `fileName`、`referer`、`userAgent`、`cookie`、`authorization`、`category`、`expectedSha256`：均可选；
- `mode`：可选，默认 `"auto"`（取值 `"auto" | "stream" | "video"`）；
- `openDialog`：可选，默认 `true`。

- **处理语义与响应**：
  - `openDialog: true`，或 `mode` 为 `"stream"` / `"video"`（需要用户在桌面端选清晰度），或 `url` 为磁力链：后端将敏感头暂存内存（可选生成 `headerRef` 票据，或直接经内存/`bridge-new-task` 事件携带，不落库不记日志），唤醒主窗口并 emit `bridge-new-task`（磁力链复用既有 `clipboard-link` 逻辑），返回 `202 Accepted`：

```json
{
  "ok": true,
  "queued": false,
  "openedDialog": true,
  "mode": "auto"
}
```

  - `openDialog: false` 且为 HTTP/HTTPS 直链（含 `thunder://` 解出 HTTP）：后端直接探测并创建任务入队，敏感头绑定至 `sensitive_headers[task_id]`，返回 `201 Created`：

```json
{
  "ok": true,
  "queued": true,
  "openedDialog": false,
  "taskId": 42,
  "fileName": "file.zip",
  "category": "archive"
}
```

  - 扩展端接管规则：仅收到 `2xx` 响应时才取消并擦除浏览器原生下载；收到非 `2xx` 或网络超时时必须自动放行浏览器默认下载。
  - **任何响应体绝不回显 `cookie` 或 `authorization`**。

### 7.4 `POST /api/v1/inspect`

- **鉴权**：必需 `X-MyFlash-Token`。
- **请求体**（`Content-Type: application/json`，上限 `64 KiB`）：

```json
{
  "url": "https://example.com/playlist.m3u8",
  "referer": "https://example.com/",
  "userAgent": "Mozilla/5.0 ...",
  "cookie": "session=...",
  "authorization": null,
  "mode": "auto"
}
```

- **处理语义**：根据 `mode`（`"auto"` 按扩展名识别 `.m3u8` / `.mpd` 走流媒体，其余走 HTTP 探测；`"stream"` 强制流媒体解析；`"video"` 调用 `yt-dlp` 解析）执行元信息探测；传入的敏感头仅在本次异步请求作用域内使用，请求结束即丢弃。
- **响应 `200 OK`**：

```json
{
  "kind": "http | hls | video",
  "probe": { "...": "可选,kind 为 http 时存在" },
  "stream": { "...": "可选,kind 为 hls 时存在(DASH 由 stream.protocol === \"dash\" 区分)" },
  "media": { "...": "可选,kind 为 video 时存在" }
}
```

---

## 8. 模块规划参考

| 路径 | 职责 | 可否依赖 `tauri` |
|---|---|---|
| `src-tauri/src/engine/download.rs` | 64 线程分段下载、慢段救援、分段速率采样、跨主机安全重定向、429 退避、大文件写缓冲 | 否 |
| `src-tauri/src/engine/db.rs` | `tasks` 增量迁移（5 列）、`Task`/`Settings` 扩展、`DEFAULT_PROXY` 常量、批量操作辅助 | 否 |
| `src-tauri/src/engine/category.rs`（或并入 `filename.rs`） | `Category` 枚举、自动分类与安全子目录映射 | 否 |
| `src-tauri/src/engine/hash.rs` | SHA-256（`sha2`）与 MD5（纯 Rust）流式校验、`HashVerifyResult` | 否 |
| `src-tauri/src/engine/headers.rs`（或并入 `probe.rs`） | `HttpHeaders`、`SensitiveHeaders`（脱敏 `Debug`）、`redact_url()`、同源重定向策略 | 否 |
| `src-tauri/src/engine/stream/` | `hls.rs` / `dash.rs` / `aes128.rs` / `mod.rs` 原生流媒体解析、AES-128 解密、分片续传与合并 | 否 |
| `src-tauri/src/engine/media.rs` | `yt-dlp` / `ffmpeg` 探测、安全子进程调用、进度解析、按需内核安装 | 否 |
| `src-tauri/src/engine/manager.rs` | 内存态敏感头管理（及可选 `headerRef` 一次性票据）、多任务类型调度、完成后自动校验、批量控制 | 否 |
| `src-tauri/src/services/bridge.rs` | `axum` 本地回环 HTTP 桥接、常量时间鉴权、Origin 防护、热重载与优雅停机 | 是（通过 `AppHandle` emit `bridge-new-task`） |
| `src-tauri/src/commands/mod.rs` | 薄层 Tauri 命令转发 | 是 |
| `extension/` | Manifest V3 浏览器扩展（Chrome/Edge/Firefox 兼容） | — |
| `src/lib/api.ts` / `src/stores/tasks.ts` / `src/features/**` | TS 契约、高频进度隔离、分类/批量/可视化/设置/多模式新建 UI | — |

---

## 9. 测试与验收清单

### 9.1 后端引擎单测与集成测试（`cargo test --manifest-path src-tauri/Cargo.toml`）

- [ ] **64 线程与分段**：`split_segments` 覆盖 `1..=64` 边界、小文件单段退化、无空洞无重叠；本地 `axum` Range 服务器 64 线程并发下载大文件并验证 SHA-256 一致。
- [ ] **慢段救援**：模拟单连接限速/卡顿，验证空闲 worker 能拆分并救援剩余段且最终文件完整一致。
- [ ] **HuggingFace / 重定向 / 限流**：本地服务器模拟跨主机 302 重定向，断言目标主机**未收到** `Cookie` 与 `Authorization`；模拟 `https -> http` 降级重定向断言被拒绝；模拟 `429` + `Retry-After` 断言按退避重试成功；验证 `hfMirror` 仅接受 `https://`。
- [ ] **数据库迁移与默认值**：使用不含新增 5 列的旧版 SQLite schema 建表并打开，验证自动迁移补齐 `category`/`referer`/`user_agent`/`expected_sha256`/`stream_meta` 且不含任何敏感列；验证 `DEFAULT_PROXY == "http://127.0.0.1:7890"`、`connections` 夹紧至 `1..=64`、`autoCategorize == false`、`bridgePort` 夹紧 `1024..=65535`（默认 `16800`）、`bridgeToken` 初始化非空且长度为 **32 位小写 hex**、`theme == "system"`、`afterComplete == "none"`。
- [ ] **隐私脱敏**：断言 `SensitiveHeaders` `Debug` 输出不含原始 `Cookie`/`Authorization`；断言 `redact_url()` 移除 userinfo 与鉴权 query；断言 `Task` 序列化 JSON 与数据库行中均不含敏感头。
- [ ] **分类与哈希**：覆盖全部 7 类扩展名映射与非法路径防御；SHA-256 与 MD5 校验通过空串、`"abc"` 及分块大文件标准向量测试；预期不匹配返回错误且保留磁盘文件。

### 9.2 桥接鉴权与安全测试

- [ ] `GET /api/v1/ping` 无 Token 返回 `200` 且仅包含 `{ ok, app, version }`。
- [ ] `/api/v1/status`、`/api/v1/tasks`、`/api/v1/inspect` 缺失 Token、错误 Token 或服务端空 Token 均返回 `401`。
- [ ] 常量时间比较函数单测覆盖等长不同、不同长度、全等用例。
- [ ] 携带 `Origin: https://evil.example` 或 `Origin: http://127.0.0.1:8080`（含 `OPTIONS` 预检）返回 `403`；`chrome-extension://...`、`moz-extension://...` 与无 `Origin` 请求正常放行且不返回 `Access-Control-Allow-Origin: *`。
- [ ] 请求体超 `64 KiB` 返回 `413`；`file://` / `javascript:` URL 返回 `400`；`fileName` 含 `../` 被安全净化。
- [ ] `POST /api/v1/tasks` 传入 `cookie`/`authorization` 后，HTTP 响应体与 SQLite 均不含明文凭据（若启用 `headerRef`，同步断言 `bridge-new-task` 事件不含明文且票据一次性消费/过期清理）。

### 9.3 AES-128 / HLS / DASH 与媒体解析测试

- [ ] **AES-128-CBC**：覆盖 FIPS 197 标准向量加解密、PKCS#7 正常去填充与损坏填充拒绝、显式 `IV` 与 `media_sequence` 大端 IV 推导。
- [ ] **HLS**：本地 `axum` 模拟 Master 多码率清单、Media 清单、AES-128 加密 TS 分片、断连后重启跳过已完成分片、`#EXT-X-BYTERANGE` 与 `#EXT-X-MAP`；验证 `SAMPLE-AES`/DRM 标记被拒绝；验证非法 URI scheme 被拒绝。
- [ ] **DASH**：本地 `axum` 模拟 `SegmentTemplate`（`$Number$`/`$Time$` + `SegmentTimeline`）、`SegmentList` 与 `SegmentBase`，校验解析结果 `StreamVariant[]` 与并发拉取合并完整性。
- [ ] **`yt-dlp` / `ffmpeg`**：单测断言参数构造禁止 shell、URL 前必有 `"--"`、包含 `--ignore-config` 与 `--no-exec`、启用 `kill_on_drop(true)`、恶意 `-exec` URL 被安全隔离；Mock `--dump-single-json` 解析为 `MediaInfo`；覆盖进度行解析与工具缺失时的 `ToolStatus`/中文提示。

### 9.4 前端与扩展测试

- [ ] **前端单测**（`pnpm test`）：分类筛选、批量操作状态同步、`parseLinks` 对 HTTP/BT/HLS/DASH/`thunder://` 的分类识别、`Live` 进度数据（含 `segments`/`stage`/`segmentDone`/`segmentTotal`）高频合并与隔离。
- [ ] **扩展自检**：
  - `node --check extension/background.js extension/content.js extension/popup.js extension/options.js`
  - `jq . extension/manifest.json > /dev/null`
  - `extension/icons/icon16.png`、`icon48.png`、`icon128.png` 存在且具备合法 PNG 文件头。

### 9.5 构建、规范与手工验收

- [ ] `cargo fmt --manifest-path src-tauri/Cargo.toml --check` 通过。
- [ ] `cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings` 通过。
- [ ] `cargo test --manifest-path src-tauri/Cargo.toml` 全部通过。
- [ ] `pnpm lint && pnpm typecheck && pnpm test && pnpm build` 全部通过。
- [ ] 代码审查确认：库代码零 `unwrap()`/`expect()`、TS 零 `any`、`engine/` 零 `tauri` 依赖、CSP 未放宽、无第三方商标/Logo/文案素材。
- [ ] `pnpm tauri dev` 实测：大文件 64 线程下载（SHA-256 与源文件一致）、下载后哈希校验弹窗、扩展接管与离线自动放行、HLS/DASH 流下载、以及（若本机已装 `yt-dlp`/`ffmpeg`）在线视频解析下载。

---

## 10. 实现偏差（以实际落地代码为准）

本章汇总实际落地代码（`src/lib/api.ts`、`src-tauri/src/commands/mod.rs`、`src-tauri/src/services/bridge.rs` 与 `src-tauri/src/engine/*`）及独立审查整改项与上文初稿契约的差异；前后端对接与后续维护均以本章及实际代码为准。

### 10.1 TypeScript 接口与事件字段偏差（`src/lib/api.ts`）

| 类型 / 事件 | 实际落地字段（前后端已对齐） | 与初稿 §6 的差异 |
|---|---|---|
| `Category` | `"video" \| "audio" \| "archive" \| "program" \| "document" \| "model" \| "image" \| "other"` | 新增 `"image"`（共 8 类）；`Category::subdir_name()` 实际使用中文目录名（`视频`、`音频`、`压缩包`、`程序`、`文档`、`AI模型`、`图片`、`其他`）；`.iso` 归入 `program`，普通 `.bin` 不误标为 `model` |
| `HttpHeaders` | `{ referer?: string; userAgent?: string; cookie?: string; authorization?: string }` | 未实现 `headerRef` 票据字段 |
| `SegmentProgress` | `{ start: number; end: number; downloaded: number }` | 去掉 `speed`/`active`，活跃线程数改由 `ProgressEvent.activeThreads` 上报 |
| `HashVerifyResult` | `{ algorithm: HashAlgorithm; actual: string; expected: string \| null; matched: boolean \| null }` | 去掉 `taskId`/`bytes`/`elapsedMs` |
| `StreamVariant` | `{ id: string; label: string; url: string; audioUrl: string \| null; bandwidth: number \| null; resolution: string \| null; codecs: string \| null; encrypted: boolean }` | `width`/`height`/`frameRate`/`hasAudio`/`requiresMerge`/`container` 收敛为 `resolution` + `encrypted` |
| `StreamInfo` | `{ url: string; streamType: "hls" \| "dash"; title: string; variants: StreamVariant[] }` | `streamType` 替代原草案 `protocol`，去掉顶层 `durationSec`/`encrypted`/`drmProtected`/`ffmpegAvailable` |
| `AddStreamReq` | `{ url: string; variantUrl: string; audioUrl?: string \| null; streamType: "hls" \| "dash"; fileName?: string; dir?: string; connections?: number; headers?: HttpHeaders }` | 直接传 `variantUrl` + `audioUrl` + `streamType`（替代 `variantId`），无手动 `category` 入参 |
| `MediaFormat` | `{ formatId: string; label: string; ext: string; resolution: string \| null; filesize: number \| null; audioOnly: boolean }` | 精简为前端展示所需字段（`filesize` 为全小写） |
| `MediaInfo` | `{ url: string; title: string; uploader: string \| null; duration: number \| null; thumbnail: string \| null; formats: MediaFormat[] }` | 使用 `uploader`/`duration`（替代 `extractor`/`durationSec`），去掉 `ffmpegAvailable` |
| `AddMediaReq` | `{ url: string; formatId: string; fileName?: string; dir?: string; connections?: number; headers?: HttpHeaders }` | 新增可选 `connections`，去掉 `container`/`category` |
| `ToolStatus` | `{ ytdlpPath: string \| null; ytdlpVersion: string \| null; ffmpegPath: string \| null; ffmpegVersion: string \| null }` | 扁平结构，且 `ytdlp*` 的 `d` 统一小写 |
| `BridgeNewTaskEvent` | `{ url: string; fileName?: string; referer?: string; userAgent?: string; cookie?: string; mode?: "auto" \| "stream" \| "video" }` | 未实现 `headerRef`；`cookie` 由桥接直接通过内存/事件透传以预填新建弹窗，**绝不落库或打印日志**（`Debug` 已脱敏为 `"***"`） |
| `Probe` | `{ url; size; acceptRanges; etag; lastModified; fileName; resolvedUrl; linkedEtag; isHuggingFace; category; isStream }` | 补充 `lastModified: string \| null`、`resolvedUrl`、`linkedEtag`、`isHuggingFace`、`isStream`；Rust 侧 `Probe.is_huggingface` 需 `#[serde(rename = "isHuggingFace")]` 对齐前端 camelCase 大小写；`linkedEtag` 为合法 64 位 hex 且用户未填 `expectedSha256` 时后端自动填入 |
| `Task` | 同 §6.1，但后端 `user_agent` 标 `#[serde(skip)]` | 前端 `Task` 不含 `userAgent`（仅落盘供后端续传） |
| `NewItem` | `{ url: string; dir?: string; fileName?: string; connections?: number; headers?: HttpHeaders; expectedSha256?: string }` | 无手动 `category` 入参，由后端 `category::classify` 自动归类 |
| `ProgressEvent` | 既有字段 + `segments?: SegmentProgress[]` + `activeThreads?: number` | 未输出 `segmentDone`/`segmentTotal`/`stage` |

### 10.2 Tauri 命令与桥接 API 偏差

**Tauri 命令（`src-tauri/src/commands/mod.rs` / `src-tauri/src/lib.rs`，共 28 个，与 `src/lib/api.ts` 一一对齐）**：

- 批量命令命名为 `pause_tasks(ids)`、`resume_tasks(ids)`、`remove_tasks(ids, delete_file)`（替代草案 `batch_pause`/`batch_resume`/`batch_remove`；`batch_restore` 未实现，恢复仍用 `restore_task`）。
- 工具安装命令为 `install_ytdlp()`（替代草案 `install_tool(name)`；仅支持安装 `yt-dlp`）。
- `regenerate_bridge_token()` 返回 `CmdResult<String>`（仅返回新生成的 32 位小写 hex Token，内部 `Manager::regenerate_bridge_token()` 返回 `Result<Settings>`）。
- `verify_task_hash(id, algorithm: String, expected: Option<String>)` 返回 `CmdResult<HashVerifyResult>`（`algorithm` 经 `HashAlgo::from_str` 校验）。

**本地 HTTP 桥接（`src-tauri/src/services/bridge.rs`）**：

- 令牌提取除 `X-MyFlash-Token` 外同时兼容 `Authorization: Bearer <token>`（均经 `constant_time_eq` 常量时间比对）。
- `GET /api/v1/status` 实际返回 `{ ok, app, version, port, downloading, queued, completed, seeding }`（含 `completed`/`seeding`/`app`/`port`，不含 `totalSpeed`/`tools`）。
- `POST /api/v1/tasks`：`openDialog: true`（或流媒体/视频页/磁力链）返回 `200 { ok: true, mode: "dialog" }`；`openDialog: false` 且为直链 HTTP 返回 `200 { ok: true, mode: "direct", task }`；上游探测/创建失败返回 `502 { ok: false, error }`；入参不含 `authorization`/`category`/`expectedSha256`。
- `POST /api/v1/inspect`：入参为 `{ url, referer?, userAgent?, cookie? }`（无 `mode`/`authorization`），自动识别并返回 `{ ok: true, kind: "magnet" | "stream" | "video" | "http", stream? | media? | probe? }`。
- 请求体上限：`router()` 须配置 `axum::extract::DefaultBodyLimit::max(64 * 1024)`（64 KiB），避免沿用 axum 默认 2 MiB（审查整改项）。

### 10.3 安全与存储实现偏差（含独立审查收敛约束）

1. **`bridge_token` 持久化位置**：因离线环境及现有 `Cargo.lock` 不包含 `keyring` crate，`bridge_token` 当前暂存于 SQLite `kv(key='settings')` JSON 中（符合 §3.4）；为防止日志泄露，`Settings` 须手写 `std::fmt::Debug` 将非空 `bridge_token` 脱敏为 `"***"`。后续若引入系统密钥库 `keyring`，须同步迁移存储并更新本文。
2. **`update_settings` 令牌保留与 `hf_mirror` 协议约束**：前端提交空 `bridge_token` 时后端保留当前已保存的旧令牌（仅当前也为空时才由 `normalized()` 调用 `getrandom::fill` 生成新 32 位小写 hex 令牌）；`hf_mirror` 非空时**仅允许 `https://`**（`links.rs` `rewrite_hf_mirror` 与 `manager.rs` `update_settings` 双重校验，拒绝 `http://` 防降级）。
3. **`yt-dlp` 敏感头传递方式**：禁止将 `Cookie` / `Authorization` 明文放入 `yt-dlp` 命令行 argv（`--add-header` 会暴露于 `ps` / `/proc/<pid>/cmdline`）。整改方案为仅在存在敏感头时创建 `0o600` 权限临时配置文件（随机名 + RAII `Drop` 立即删除），通过 `--ignore-config` + `--config-locations <path>` 传递，确保 `inspect_media` 与 `run_media` 的 argv 均不含明文凭据。
4. **`install_ytdlp` 完整性校验**：从同一 GitHub Release 获取 `SHA2-256SUMS`（`https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS`），下载临时文件 `.tmp` 后经 `checksum::compute_file_hash(..., HashAlgo::Sha256)` 校验目标资产 64 位 hex 摘要；无法获取校验表或哈希不匹配时立即删除 `.tmp` 并拒绝替换既有二进制。
5. **扩展端协议白名单**：`extension/background.js` 须移除 `ftp:` 放行，与后端 `links.rs` 白名单（`http:`/`https:`/`magnet:`/`thunder:`）保持一致。

### 10.4 实际模块路径差异

- `src-tauri/src/engine/checksum.rs`（初稿写作 `hash.rs`）：SHA-256（`sha2`）与纯 Rust RFC 1321 MD5 流式校验。
- `src-tauri/src/engine/stream.rs`（初稿写作 `stream/` 目录）：单文件包含 HLS/DASH 解析、纯 Rust `AES-128-CBC` 解密、分片续传与合并。
- `src-tauri/src/engine/probe.rs`（初稿写作 `headers.rs`）：包含 `HttpHeaders`、`SecretHeaders`（无 `Debug`）、`Probe`、`redact_url` 与同源重定向客户端策略。
- `src-tauri/src/engine/category.rs` 与 `src-tauri/src/engine/media.rs`：与初稿一致。
- `src-tauri/src/services/bridge.rs` 与 `src-tauri/src/services/mod.rs`：桥接本身仅通过回调 `BridgeCallback` 解耦 Tauri（事件发射与窗口唤醒在 `lib.rs` 中完成）。
- `src-tauri/Cargo.toml`：`axum`/`sha2` 已移至 `[dependencies]` 并从 `[dev-dependencies]` 移除，其余版本完全复用 `Cargo.lock`。

