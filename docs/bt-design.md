# BT / 磁力 / 迅雷链接 设计(P1)

状态:前后端均已实现(见各处"实现偏差")。本文是前后端接口契约,实现与本文不一致时以本文为准并同步修改本文。

## 范围

- 输入:`magnet:?xt=urn:btih:...`(40 位 hex 或 32 位 base32)、本地 `.torrent` 文件(新建弹窗"打开种子"、拖拽到窗口、命令行/单实例参数)、`thunder://` 迅雷专用链(base64 解码 `AA<真实链接>ZZ`,解出 http/https/magnet/ftp 后按真实链接处理;ftp 暂不支持则报错)。
- 解析种子 → 用户勾选要下载的文件 → 创建 BT 任务,进入与 HTTP 相同的队列(计入"最大同时任务数")。
- 暂停/继续/删除(可删文件)/重新下载/打开文件/打开目录;BT 任务禁止重命名。
- 完成后做种:全局开关 `seedAfterComplete`(默认关)。做种中的任务状态为 `seeding`,不占下载并发名额;暂停即停止做种并转为 `completed`。应用重启后不自动恢复做种(简化,后续可做)。
- 明确不做:BT 资源分享网络、加速服务。

## 后端

### 依赖

`librqbit = { version = "9.1", default-features = false, features = ["rust-tls"] }`(与项目统一使用 rustls)。

### 模块

- `engine/links.rs`:`decode_thunder(&str) -> Result<String>`、`is_magnet(&str) -> bool`、`normalize_link(&str) -> Result<LinkKind>`(`Http(url)` / `Magnet(uri)`),拒绝 `file://` 等其他 scheme。`probe::validate_url` 保持仅 http/https;`Manager::add` 先经 `normalize_link`,thunder 解出 http 走原 HTTP 流程。
- `engine/torrent.rs`:封装 librqbit `Session`,不依赖 tauri。
  - Session 懒创建(首个 BT 操作时),`persistence: None`、`fastresume: false`,DHT 开启但 DHT 持久化目录放在应用数据目录(`Manager::new` 增加 `data_dir` 参数传入;不要写到 librqbit 默认的系统配置目录)。
  - 代理:设置的代理为 `socks5://` / `socks5h://` 时传给 `ConnectionOptions.proxy_url`;HTTP 代理无法承载 BT 对等连接,直接连接(在设置页提示)。
  - 限速:全局限速 `speed_limit_kb` 同时作为 BT session 的 `download_bps`(HTTP 与 BT 各自一份预算),设置变更时运行期更新。
  - 解析:`inspect(source) -> TorrentInfo`。magnet 用 `list_only: true` 获取元数据,超时 90 秒,可取消;得到的种子字节(`ListOnlyResponse.torrent_bytes`)按 info_hash 缓存在内存,供随后 `add_torrent` 使用,避免重复解析。
  - 下载:`add_torrent(bytes, output_folder, only_files, overwrite: true)`;重启/继续时同样以 `overwrite: true` 重新添加,librqbit 会校验已有分片后续传。
  - 运行循环:每 250ms 读取 `handle.stats()`,上报 `Event::Progress { downloaded: progress_bytes, speed: download_speed 换算为 B/s }`,每 ≥1s 落盘 `downloaded`;取消令牌触发时从 session 删除该种子(`delete(id, false)`,保留文件)并返回 `Paused`;`finished` 时根据做种开关返回 `Completed` 或进入做种。
- 路径安全:种子内文件路径不可信。`inspect` 时对每个文件路径分量检查(拒绝 `..`、绝对路径、盘符、Windows 保留名/非法字符),发现不安全路径的文件标记 `safe: false`,若全部不安全则报错。即使 librqbit 自身有校验也要做这一层。
  - **实现偏差**:librqbit 的文件系统存储在添加种子时会为种子中**每个**文件(含未选中的)创建/打开磁盘文件,无法只跳过不安全文件。因此 `add_torrent` 遇到含任何 `safe: false` 文件的种子会整体拒绝("种子包含不安全的文件路径,无法添加");`inspect_torrent` 仍正常返回并标注 `safe`,供前端展示;前端解析到任何 `safe: false` 文件即把该种子标为错误、不可添加。
  - padding 文件(BEP 47)不出现在 `files` 中,`index` 保持 librqbit 原始索引(可能不连续)。
- 保存位置:单文件种子 → `output_folder = dir`,`file_name = 净化后的文件名`;多文件种子 → `output_folder = dir/<净化后的种子名>`,`file_name = 净化后的种子名`(即目录)。名字冲突沿用 `unique_name` + `name_taken` 规则。"打开文件/目录"对多文件任务打开该文件夹。
  - **实现偏差**:librqbit 总是把单文件写成 `output_folder/<种子内原名>`,无法改名。因此单文件种子在原名冲突(或原名需净化)时改放子目录:`file_name = <不冲突的主文件名,如 "movie (1)">`(目录),`output_folder = dir/file_name`;此时任务路径与多文件任务一样是目录。判定规则(`torrent::output_folder`):多文件或 `file_name != 原文件名` → `dir/file_name`,否则 `dir`。
- 删除文件:BT 任务删除文件时只删除该任务种子中列出的文件(以及随后为空的目录),不得递归删除用户目录。
  - **实现偏差**:因 librqbit 会为未选中的文件也创建(通常为空的)文件,删除时删除种子列出的全部文件,而非仅选中文件;删除范围仍限定在任务自己的 `output_folder` 内,目录只用 `remove_dir` 删空目录。
- 代理:会话在首次 BT 操作时按当时设置创建,之后修改代理需重启应用才对 BT 生效(限速运行期立即生效)。

### 数据库迁移(`engine/db.rs`)

`tasks` 表新增列(启动时按 `PRAGMA table_info` 检测缺失后 `ALTER TABLE ADD COLUMN`):

| 列 | 类型 | 说明 |
|---|---|---|
| `kind` | TEXT NOT NULL DEFAULT 'http' | `http` / `bt` |
| `info_hash` | TEXT | 40 位小写 hex |
| `torrent` | BLOB | 种子元数据字节(magnet 解析后也保存,重启无需再解析) |
| `bt_files` | TEXT NOT NULL DEFAULT '[]' | 选中的文件索引 JSON |
| `uploaded` | INTEGER NOT NULL DEFAULT 0 | 已上传字节 |

`url` 列对 BT 任务保存 magnet 链接(由 .torrent 添加时生成 `magnet:?xt=urn:btih:<hash>&dn=<name>`)。新增状态常量 `SEEDING = "seeding"`。同一 info_hash 已有未删除任务时拒绝重复添加("该种子已在任务列表中")。

### Settings

新增 `seedAfterComplete: bool`(默认 false)。

### 命令(`commands/mod.rs`,保持薄层)

```rust
#[tauri::command] async fn inspect_torrent(source: TorrentSource) -> CmdResult<TorrentInfo>
#[tauri::command] async fn add_torrent(req: AddTorrentReq) -> CmdResult<Task>
```

`TorrentSource`(serde `tag = "type"`, camelCase):`{ "type": "magnet", "uri": string }` 或 `{ "type": "file", "path": string }`。`magnet` 来源同时接受 `thunder://` 迅雷磁力链(经 `engine/links.rs` 解码,解出非磁力链接时报错);`file` 只接受本地磁盘上扩展名 `.torrent`、大小 ≤ 16 MiB 的普通文件(拒绝 UNC/网络/设备路径),读取由后端完成(前端不获得文件系统权限)。

```ts
interface TorrentFile { index: number; path: string; size: number; safe: boolean }
interface TorrentInfo { infoHash: string; name: string; totalSize: number; files: TorrentFile[] }
interface AddTorrentReq { infoHash: string; dir?: string; files: number[] }   // files 为空数组 = 全部安全文件
```

`add_torrent` 要求同一 info_hash 先经过 `inspect_torrent`(内存缓存);缓存不存在时报错"请重新解析种子"。

`add_tasks` 的 `NewItem.url` 现在也接受 `thunder://`(解出 http 则按 HTTP 添加)。magnet 不走 `add_tasks`,前端须走 inspect → add_torrent;若 `add_tasks` 收到 magnet/解出 magnet,返回错误"磁力链接请通过 BT 解析添加"。

### Task 序列化新增字段

```ts
kind: "http" | "bt";
infoHash: string | null;
uploaded: number;
status: "queued" | "downloading" | "paused" | "completed" | "seeding" | "error";
```

`task-progress` 事件新增可选字段 `peers?: number`、`upSpeed?: number`、`uploaded?: number`(BT 任务提供;做种中 `speed` 为 0)。

错误文案约定:`add_tasks`/`probe_url` 遇 magnet 返回"磁力链接请通过 BT 解析添加";重复 info_hash(含回收站中的任务)返回"该种子已在任务列表中";缓存缺失返回"请重新解析种子";BT 任务 `rename_task` 返回"BT 任务不支持重命名";magnet 解析超时返回"解析磁力链接超时:90 秒内未获取到种子信息"。

`file` 来源另要求绝对路径。完成通知:进入 `completed` 或 `seeding` 时通知一次,做种停止转为 `completed` 时不重复通知。

### 外部入口

- 剪贴板监听:单个 http/https/magnet/thunder 链接都触发 `clipboard-link`。
- 单实例/命令行参数:链接同上;以 `.torrent` 结尾且存在的文件路径触发新事件 `torrent-file`(payload 为路径字符串)。仅处理重复启动转交的参数;首次启动的命令行参数暂不处理(前端此时尚未就绪)。
- 不在本阶段注册系统 magnet 协议/.torrent 文件关联(安装包阶段做)。

## 前端

- `src/lib/api.ts`:同步上述类型与 `inspectTorrent` / `addTorrent`、`torrent-file` 事件订阅(tauri-specta 尚未接入,继续手写)。
- `parseLinks`:识别 http/https/magnet/thunder(含 URL 百分号编码的 `thunder://`),每行一个;前端解码 `thunder://`,若解出合法磁力链接则归入 `bt`(以解码后的 magnet URI 走 BT 解析流程),其余 `thunder://` 仍归入 `http` 交由后端 `add_tasks` 处理。
- 新建任务弹窗:
  - 链接框 + "打开种子文件"按钮(`plugin-dialog` `open({ filters: [{ name: "种子", extensions: ["torrent"] }], multiple: true })`)。
  - 有 BT 来源时,点"下一步/解析"逐个 `inspectTorrent`,展示每个种子:名称、总大小、解析中/失败状态、文件列表(复选框、路径、大小,全选/全不选,不安全文件禁用并标注),显示已选大小。
  - "开始下载":HTTP 链接走 `addTasks`,每个种子走 `addTorrent`;失败项保留并显示错误。
  - 窗口拖拽 `.torrent` 文件(`getCurrentWebview().onDragDropEvent`)与 `torrent-file` 事件都打开弹窗并预填该种子。
- 任务列表:BT 任务用磁铁图标;`seeding` 显示"做种中"与上传速度;BT 任务隐藏/禁用重命名;"已完成"视图包含 `seeding`;`downloading` 视图包含 queued/downloading/paused/error。
- 设置页:新增"完成后继续做种"开关;代理说明 BT 仅支持 SOCKS5 代理。
- UI 文案中文;不使用迅雷商标/图标。

## 测试

- 单测:thunder 解码(合法/非法 base64/缺 AA ZZ/解出非法 scheme)、magnet 识别、种子文件路径净化、DB 迁移(旧表升级)、`seeding` 状态与筛选。
- 集成:用 `librqbit::create_torrent` 在临时目录生成种子,一个 session 做种,另一个 session 通过 `initial_peers` 指向 127.0.0.1 下载,校验 SHA-256 一致;如在 CI 环境不稳定可 `#[ignore]` 并说明。
- 前端:`parseLinks` 分类、store 筛选含 `seeding`。
