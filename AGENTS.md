# AGENTS.md

my-flash:仿迅雷(Thunder)的桌面下载工具。本文件是所有 AI 编码工具共用的项目规范,后续开发必须遵守。Claude Code 专用补充见 `CLAUDE.md`。

> 状态:路线第 1–4 阶段的 P0 功能已实现(HTTP 分段下载、续传、调度、限速、代理、托盘、剪贴板监听、任务/设置界面);P1 的 BT(.torrent / magnet,基于 `librqbit`,含文件选择与做种开关)和迅雷 `thunder://` 链接解码已实现,接口契约见 `docs/bt-design.md`。尚未实现:tauri-specta 类型绑定(前端类型目前手写在 `src/lib/api.ts`)、shadcn/ui(目前用 Tailwind + 自定义样式)、i18n、CI、浏览器扩展/HLS、magnet/.torrent 系统关联。

## 1. 产品目标

做一个 Windows 优先(兼顾 macOS/Linux)的多协议下载管理器,体验对标迅雷:

**MVP(P0)**
- HTTP/HTTPS 下载:多线程分段(默认 16 连接,可配 1–32;段下完的连接会拆分剩余最多的段继续下载)、断点续传、失败重试、限速。
- 任务管理:新建(单个/批量粘贴链接)、暂停、继续、删除(可选同时删文件)、重试、重命名、打开文件/所在目录。
- 任务列表 UI:进度条、实时速度、剩余时间、状态筛选(下载中/已完成/回收站)、搜索。
- 设置:默认下载目录、最大同时任务数、全局限速、代理(HTTP/SOCKS5)、开机自启、托盘常驻。**默认代理为 `http://127.0.0.1:7890`,探测与所有下载共用同一个走代理的 HTTP 客户端**(常量 `DEFAULT_PROXY` 在 `engine/db.rs`);设置里清空代理则回退系统代理。BT 对等连接只能走 `socks5://`/`socks5h://` 代理,设置为 HTTP 代理时 BT 直连(代理变更需重启应用才对 BT 生效)。
- 剪贴板监听:检测到下载链接时弹出新建任务窗口。
- 下载完成通知、完成后可选动作(打开、关机)。

**P1**
- BitTorrent:.torrent 文件与 magnet 链接,文件选择、做种开关。
- 浏览器扩展(Chrome/Edge,Manifest V3)接管下载,通过 Native Messaging 或本地回环 HTTP 与主程序通信。
- 下载分类(视频/文档/压缩包/程序)与自动归档目录。
- 下载完成后校验(MD5/SHA-256)。
- 流媒体:m3u8/HLS 下载与合并。

**P2**
- FTP/SFTP、计划任务(定时下载)、云盘离线、多语言(先中文、英文)。

**明确不做**:会员加速、P2P 资源共享网络、广告。

## 2. 技术栈(已选定,不要随意更换)

| 层 | 选型 | 理由 |
|---|---|---|
| 桌面壳 | **Tauri 2** | 安装包小(~10MB)、内存低,优于 Electron;自带托盘、自启、通知、单实例插件 |
| 下载引擎 | **Rust**:`tokio` + `reqwest`(rustls)+ `futures` | 高并发 IO、分段下载、零拷贝写盘,性能与稳定性适合下载器 |
| BT/magnet(P1) | `librqbit`(纯 Rust)| 无需外部进程,与引擎同进程 |
| HLS(P1) | `m3u8-rs` + 自研分片下载,合并用内置逻辑,转封装可选 ffmpeg | |
| 持久化 | **SQLite**(`sqlx` 或 `rusqlite`)| 任务、分段状态、设置;断点信息必须落盘 |
| 前端框架 | **React 19 + TypeScript(strict)+ Vite** | |
| 状态管理 | **Zustand 5** | 任务列表高频更新,用 selector 精确订阅 |
| UI | **Tailwind CSS 4 + shadcn/ui(Radix)** + `lucide-react` 图标 | 可深度定制成迅雷风格 |
| 列表性能 | `@tanstack/react-virtual` | 任务多时虚拟滚动 |
| 前后端通信 | Tauri `invoke`(命令)+ `emit`(事件,进度节流推送) | |
| 类型共享 | `specta` / `tauri-specta` 生成 TS 绑定 | 避免前后端类型漂移 |
| 前端测试 | Vitest + Testing Library;E2E 用 Playwright(必要时)| |
| 后端测试 | `cargo test` + `wiremock`/本地 axum 测试服务器(支持 Range)| |
| 包管理 | **pnpm**(前端)、cargo(后端)| |
| 打包 | Tauri bundler(Windows: NSIS/MSI;macOS: dmg;Linux: AppImage/deb)| |

**环境前提**:Node 22、Rust stable(MSVC 目标)、VS Build Tools(C++)、pnpm 10(本机经 `npm i -g pnpm@10` 安装,corepack 下载 pnpm 在本机会失败)、WebView2(Win11 自带)。TypeScript 固定在 6.x(typescript-eslint 暂不支持 TS 7)。不要在未经用户同意时替换为 Electron 等其他方案。

## 3. 目录结构(目标)

```
my-flash/
├─ AGENTS.md / CLAUDE.md
├─ package.json, pnpm-lock.yaml, vite.config.ts, tsconfig.json
├─ src/                      # 前端
│  ├─ app/                   # 入口、路由、全局 provider
│  ├─ features/              # 按功能分模块:tasks/ new-task/ settings/ ...
│  ├─ components/ui/         # shadcn 基础组件
│  ├─ stores/                # Zustand stores
│  ├─ lib/                   # tauri 绑定封装、格式化工具(字节/速度/时间)
│  └─ bindings.ts            # tauri-specta 生成,禁止手改
├─ src-tauri/
│  ├─ Cargo.toml, tauri.conf.json, capabilities/
│  └─ src/
│     ├─ main.rs / lib.rs    # 启动、插件、托盘
│     ├─ commands/           # #[tauri::command] 薄层,只做参数校验与转发
│     ├─ engine/             # 下载引擎(与 Tauri 解耦,可独立测试)
│     │  ├─ scheduler.rs     # 任务队列、并发数、全局限速
│     │  ├─ http/            # 探测(HEAD/Range)、分段、重试、续传
│     │  ├─ torrent/         # P1
│     │  └─ storage.rs       # 预分配文件、随机写、校验
│     ├─ db/                 # schema、迁移、DAO
│     └─ services/           # 剪贴板监听、通知、代理、自启
├─ extension/                # P1 浏览器扩展
└─ docs/                     # 设计文档、ADR
```

## 4. 架构约束

1. **引擎与 UI 解耦**:`engine/` 不得依赖 `tauri` crate,通过 trait / channel 向外报告事件,便于单测与未来做 CLI/daemon。
2. **commands 层要薄**:只做反序列化、校验、调用引擎;业务逻辑不写在命令函数里。
3. **断点续传必须可靠**:下载前用 HEAD(失败回退 `Range: bytes=0-0` GET)探测 `Content-Length`、`Accept-Ranges`、`ETag`/`Last-Modified`;续传前校验 ETag/大小未变,变了则重新下载。不支持 Range 的服务器退化为单线程。
4. **分段状态持久化**:每段的 `[start, end, downloaded]` 周期性(≤1s 或 ≥1MB)写入 SQLite;崩溃/断电后能恢复。
5. **文件写入**:先预分配 `*.part`(或 `.mf` 临时文件),完成后原子重命名;文件名处理 Windows 非法字符、保留名、超长路径,同名冲突自动加序号。
6. **进度事件节流**:后端合并后以 ≤ 4–10 次/秒推送,前端不得逐字节更新状态。
7. **速度计算**:滑动窗口(如 3–5 秒)平滑,ETA 基于平滑速度。
8. **限速**:令牌桶,支持全局与单任务两级。
9. **并发**:全局最大并发任务数 + 每任务最大连接数;超出排队。应用退出时必须优雅暂停并落盘。
10. **单实例**:使用 Tauri single-instance 插件;重复启动把参数(链接/.torrent)转交已有实例。

## 5. 安全要求

- 下载链接、文件名、响应头均视为**不可信输入**:文件名必须净化,禁止路径穿越(`..`、绝对路径、盘符);保存路径必须限制在用户选定目录内。
- 校验 URL scheme 白名单(http/https/ftp/magnet),拒绝 `file://` 等。
- 默认启用 TLS 证书校验(rustls),不得为"方便"关闭;"忽略证书错误"仅作为任务级显式选项。
- Tauri `capabilities` 遵循最小权限,只开放必要的 fs/shell/notification 能力;前端禁止直接拿到任意文件系统访问。启用严格 CSP。
- 浏览器扩展与本地服务通信:仅监听 `127.0.0.1`,使用随机 token 或 Native Messaging 校验来源,防止网页伪造请求。
- 凭据(代理密码、站点登录)存系统密钥库(`keyring`),不写入日志和明文数据库。
- 不下载后自动执行任何文件。

## 6. 代码规范

**Rust**
- `cargo fmt` + `cargo clippy -- -D warnings` 必须通过。
- 错误用 `thiserror` 定义领域错误,命令边界转为可序列化错误;库代码禁止 `unwrap()`/`expect()`(测试除外)。
- 异步任务可取消(`CancellationToken`),不得泄漏后台任务。
- 日志用 `tracing`,日志文件滚动,URL 中的 token/密码要脱敏。

**TypeScript / React**
- `strict: true`,禁止 `any`;ESLint + Prettier(或 Biome)通过。
- 函数组件 + hooks;Zustand 用 selector 订阅,避免整 store 订阅造成列表全量重渲染。
- 高频更新数据(进度、速度)与低频元数据分开存放。
- 大列表必须虚拟化;不在渲染路径里做重计算。
- UI 文案集中在 i18n 资源文件,先 `zh-CN`,预留 `en`。

**命名与提交**
- Rust 模块 snake_case;React 组件 PascalCase 文件名;其他前端文件 kebab-case。
- 提交信息用 Conventional Commits(`feat:`、`fix:`、`refactor:`、`test:`、`docs:`、`chore:`),一次提交一件事。

## 7. UI/UX 指引(对标迅雷)

- 布局:左侧导航(正在下载 / 已完成 / 回收站 / 设置),右侧任务列表,顶部"新建任务"按钮 + 搜索,底部状态栏显示总下载速度。
- 任务行:文件类型图标、文件名、大小、进度条、速度、剩余时间、操作按钮(暂停/继续/打开目录/删除)。
- 新建任务弹窗:多行链接输入,自动解析文件名与大小,可改保存目录、连接数。
- 支持拖拽链接/.torrent 文件到窗口、右键菜单、系统托盘(关闭窗口最小化到托盘)。
- 支持亮/暗主题,跟随系统。
- 原创视觉与图标,**不得使用迅雷的商标、Logo、图标或素材**。
- 无障碍:可键盘操作,颜色对比度满足 WCAG AA。

## 8. 测试与验收

- 引擎层:单元测试覆盖分段切分、续传恢复、重试退避、限速、文件名净化;集成测试用本地支持 Range 的测试服务器,覆盖:正常下载、中途断连续传、不支持 Range、重定向、ETag 变化、磁盘空间不足。
- 前端:关键 store 与格式化函数单测;任务列表与新建任务流程组件测试。
- 完成一个功能的标准:`cargo test`、`cargo clippy`、`pnpm lint`、`pnpm typecheck`、`pnpm test` 全部通过,并在 `pnpm tauri dev` 中实际手动跑通该功能(下载文件的 SHA-256 与源文件一致)。
- 性能基线:本地回环下 8 线程下载大文件,速度不低于单线程 `curl` 的同量级;1000 个任务的列表滚动保持流畅。

## 9. 常用命令(脚手架建立后生效,以实际 `package.json` / `Cargo.toml` 为准)

```bash
pnpm install          # 安装前端依赖
pnpm tauri dev        # 开发运行
pnpm tauri build      # 打包
pnpm lint && pnpm typecheck && pnpm test
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml -- -D warnings
```

## 10. 开发路线

1. 脚手架:`git init`、Tauri 2 + React + TS + Tailwind + shadcn、tauri-specta、CI(lint/test)。
2. 引擎核心:单连接下载 → 探测 → 多段下载 → 续传 → SQLite 持久化。
3. 调度器:队列、并发、限速、事件推送。
4. 前端:任务列表、新建任务、设置、托盘、剪贴板监听。
5. 打磨:通知、完成动作、分类、主题、i18n、安装包。
6. P1:BT/magnet → 浏览器扩展 → HLS。

每个阶段结束前需自测通过再进入下一阶段;范围外的功能先在 `docs/` 记录,不要顺手实现。
