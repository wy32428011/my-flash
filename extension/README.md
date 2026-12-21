# my-flash 下载助手（浏览器扩展）

Manifest V3 浏览器扩展，用于将网页下载、流媒体（HLS/DASH）、AI 大模型文件与在线视频一键发送到本地 **my-flash** 桌面下载器。

## 主要功能

- **自动接管下载**：按扩展名白名单、最小文件大小和域名黑名单自动接管下载，附带站点 Cookie、`Referer` 与 `User-Agent`；仅在桌面端返回 `2xx` 后取消浏览器下载，**桌面端离线或报错时自动放行浏览器默认下载**。
- **网页资源嗅探**：按标签页实时嗅探 `.m3u8` / `.mpd`、视频、音频、压缩包以及 AI 大模型（`.gguf` / `.safetensors` / `.onnx` / `.pt` / `.bin`），过滤小分片与重复链接，支持一键单发、批量发送与复制链接。
- **视频悬浮按钮**：在 YouTube、Bilibili、X（Twitter）、TikTok、Reddit、Vimeo、Twitch 等 SPA 视频页面悬停 `<video>` 时注入低调的 `my-flash` 按钮（使用 Shadow DOM 隔离样式），支持黑名单关闭。
- **右键菜单**：
  - 使用 my-flash 下载此链接
  - 使用 my-flash 下载此视频/音频
  - 使用 my-flash 解析此页面视频

## 安装方法

### Chrome / Edge（开发者模式）

1. 打开 `chrome://extensions/`（Edge 打开 `edge://extensions/`）。
2. 打开右上角 **开发者模式**。
3. 点击 **加载已解压的扩展程序**，选择本仓库的 `extension/` 目录。
4. 将 **my-flash 下载助手** 固定到工具栏，便于查看连接状态和嗅探资源。

### Firefox（Manifest V3）

1. 打开 `about:debugging#/runtime/this-firefox`。
2. 点击 **临时载入附加组件**，选择 `extension/manifest.json`。
3. 本扩展的 `manifest.json` 已包含 `browser_specific_settings.gecko`（要求 Firefox `121.0+`）。若你使用的 Firefox 版本要求使用 `background.scripts` 而非 `service_worker`，请在本地测试副本中将 `background` 字段改为 `"scripts": ["background.js"]` 后加载。

## 与桌面端 Token 配对

1. 启动 **my-flash** 桌面端，进入 **设置 → 浏览器扩展桥接**。
2. 确认本地桥接已开启，记下 **端口**（默认 `16800`）并复制 **Token（`X-MyFlash-Token`）**。
3. 在浏览器中点击扩展图标，点击右上角齿轮图标打开扩展设置页（或右键扩展图标 → **选项**）。
4. 填入本地端口和 Token，点击 **测试连接**，看到“连接成功且 Token 校验通过”后点击 **保存设置**。

## 安全与隐私

- 仅与本机 `http://127.0.0.1:<port>` 通信，不向任何外部服务器发送数据。
- Token 仅保存在浏览器本地 `storage.local`（不随云端账号同步）。
- Cookie 仅在用户或规则触发下载/解析时随请求发送给本地桌面端。
- 默认忽略 `127.0.0.1` / `localhost` 自身流量，以及非 `http://` / `https://` 的页面资源。

## 本地桥接接口约定

| 方法 | 路径 | 鉴权 | 用途 |
| --- | --- | --- | --- |
| `GET` | `/api/v1/ping` | 无 | 探测桌面端是否在线（返回 `{ ok, app, version }`） |
| `GET` | `/api/v1/status` | `X-MyFlash-Token` | 验证 Token 并获取桌面端状态 |
| `POST` | `/api/v1/tasks` | `X-MyFlash-Token` | 新建任务：`{ url, fileName?, referer?, userAgent?, cookie?, mode?: "auto" \| "stream" \| "video", openDialog?: boolean }` |
| `POST` | `/api/v1/inspect` | `X-MyFlash-Token` | 解析网页视频/资源信息 |
