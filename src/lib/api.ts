import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type TaskStatus = "queued" | "downloading" | "paused" | "completed" | "seeding" | "error";

export type TaskKind = "http" | "bt" | "hls" | "video";

export type Category =
  | "video"
  | "audio"
  | "archive"
  | "program"
  | "document"
  | "model"
  | "image"
  | "other";

export type HashAlgorithm = "sha256" | "md5";

export type ThemeMode = "system" | "light" | "dark";

export type AfterCompleteMode = "none" | "open_folder";

export interface HttpHeaders {
  referer?: string;
  userAgent?: string;
  cookie?: string;
  authorization?: string;
}

export interface SegmentProgress {
  start: number;
  end: number;
  downloaded: number;
}

export interface HashVerifyResult {
  algorithm: HashAlgorithm;
  actual: string;
  expected: string | null;
  matched: boolean | null;
}

export interface StreamVariant {
  id: string;
  label: string;
  url: string;
  audioUrl: string | null;
  bandwidth: number | null;
  resolution: string | null;
  codecs: string | null;
  encrypted: boolean;
}

export interface StreamInfo {
  url: string;
  streamType: "hls" | "dash";
  title: string;
  variants: StreamVariant[];
}

export interface AddStreamReq {
  url: string;
  variantUrl: string;
  audioUrl?: string | null;
  streamType: "hls" | "dash";
  fileName?: string;
  dir?: string;
  connections?: number;
  headers?: HttpHeaders;
}

export interface MediaFormat {
  formatId: string;
  label: string;
  ext: string;
  resolution: string | null;
  filesize: number | null;
  audioOnly: boolean;
}

export interface MediaInfo {
  url: string;
  title: string;
  uploader: string | null;
  duration: number | null;
  thumbnail: string | null;
  formats: MediaFormat[];
}

export interface AddMediaReq {
  url: string;
  formatId: string;
  fileName?: string;
  dir?: string;
  connections?: number;
  headers?: HttpHeaders;
}

export interface ToolStatus {
  ytdlpPath: string | null;
  ytdlpVersion: string | null;
  ffmpegPath: string | null;
  ffmpegVersion: string | null;
}

export interface BridgeNewTaskEvent {
  url: string;
  fileName?: string;
  referer?: string;
  userAgent?: string;
  cookie?: string;
  mode?: "auto" | "stream" | "video";
}

export interface Task {
  id: number;
  kind: TaskKind;
  /** BT 任务为 magnet 链接 */
  url: string;
  /** BT 任务的 40 位小写 hex info hash;HTTP 任务为 null */
  infoHash: string | null;
  fileName: string;
  dir: string;
  size: number | null;
  downloaded: number;
  /** 已上传字节(BT 做种) */
  uploaded: number;
  status: TaskStatus;
  error: string | null;
  connections: number;
  trashed: boolean;
  createdAt: number;
  completedAt: number | null;
  category: Category;
  referer: string | null;
  expectedSha256: string | null;
}

export interface Settings {
  downloadDir: string;
  maxConcurrent: number;
  connections: number;
  speedLimitKb: number;
  proxy: string;
  clipboardWatch: boolean;
  closeToTray: boolean;
  /** BT 任务完成后继续做种 */
  seedAfterComplete: boolean;
  autoCategorize: boolean;
  hfMirror: string;
  bridgeEnabled: boolean;
  bridgePort: number;
  bridgeToken: string;
  ytdlpPath: string;
  ffmpegPath: string;
  theme: ThemeMode;
  afterComplete: AfterCompleteMode;
  /** 启动时自动检查 GitHub 更新 */
  autoCheckUpdate: boolean;
}

export interface Probe {
  url: string;
  size: number | null;
  acceptRanges: boolean;
  etag: string | null;
  lastModified: string | null;
  fileName: string;
  resolvedUrl: string;
  linkedEtag: string | null;
  isHuggingFace: boolean;
  category: Category;
  isStream: boolean;
}

export interface NewItem {
  url: string;
  dir?: string;
  fileName?: string;
  connections?: number;
  headers?: HttpHeaders;
  expectedSha256?: string;
}

export interface AddResult {
  url: string;
  task: Task | null;
  error: string | null;
}

export interface ProgressEvent {
  id: number;
  downloaded: number;
  speed: number;
  /** BT 任务:已连接的对等节点数 */
  peers?: number;
  /** BT 任务:上传速度 B/s */
  upSpeed?: number;
  /** BT 任务:累计已上传字节 */
  uploaded?: number;
  /** HTTP 多段下载:各分段实时进度 */
  segments?: SegmentProgress[];
  /** HTTP 多段下载:当前活跃线程数 */
  activeThreads?: number;
}

export type TorrentSource = { type: "magnet"; uri: string } | { type: "file"; path: string };

export interface TorrentFile {
  index: number;
  path: string;
  size: number;
  /** 路径不安全(穿越/绝对路径/保留名等)的文件不可选 */
  safe: boolean;
}

export interface TorrentInfo {
  infoHash: string;
  name: string;
  totalSize: number;
  files: TorrentFile[];
}

export interface AddTorrentReq {
  infoHash: string;
  dir?: string;
  /** 选中的文件索引;空数组表示全部安全文件 */
  files: number[];
}

export const api = {
  listTasks: () => invoke<Task[]>("list_tasks"),
  probeUrl: (url: string, headers?: HttpHeaders) =>
    invoke<Probe>("probe_url", headers ? { url, headers } : { url }),
  addTasks: (items: NewItem[]) => invoke<AddResult[]>("add_tasks", { items }),
  pauseTask: (id: number) => invoke<void>("pause_task", { id }),
  pauseTasks: (ids: number[]) => invoke<void>("pause_tasks", { ids }),
  resumeTask: (id: number) => invoke<void>("resume_task", { id }),
  resumeTasks: (ids: number[]) => invoke<void>("resume_tasks", { ids }),
  pauseAll: () => invoke<void>("pause_all"),
  resumeAll: () => invoke<void>("resume_all"),
  redownloadTask: (id: number) => invoke<void>("redownload_task", { id }),
  removeTask: (id: number, deleteFile: boolean) =>
    invoke<void>("remove_task", { id, deleteFile }),
  removeTasks: (ids: number[], deleteFile: boolean) =>
    invoke<void>("remove_tasks", { ids, deleteFile }),
  restoreTask: (id: number) => invoke<void>("restore_task", { id }),
  renameTask: (id: number, name: string) => invoke<void>("rename_task", { id, name }),
  verifyTaskHash: (id: number, algorithm: HashAlgorithm, expected?: string) =>
    invoke<HashVerifyResult>(
      "verify_task_hash",
      expected !== undefined ? { id, algorithm, expected } : { id, algorithm },
    ),
  inspectTorrent: (source: TorrentSource) => invoke<TorrentInfo>("inspect_torrent", { source }),
  addTorrent: (req: AddTorrentReq) => invoke<Task>("add_torrent", { req }),
  inspectStream: (url: string, headers?: HttpHeaders) =>
    invoke<StreamInfo>("inspect_stream", headers ? { url, headers } : { url }),
  addStream: (req: AddStreamReq) => invoke<Task>("add_stream", { req }),
  inspectMedia: (url: string, headers?: HttpHeaders) =>
    invoke<MediaInfo>("inspect_media", headers ? { url, headers } : { url }),
  addMedia: (req: AddMediaReq) => invoke<Task>("add_media", { req }),
  getToolStatus: () => invoke<ToolStatus>("get_tool_status"),
  installYtdlp: () => invoke<ToolStatus>("install_ytdlp"),
  regenerateBridgeToken: () => invoke<string>("regenerate_bridge_token"),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  openTaskFile: (id: number) => invoke<void>("open_task_file", { id }),
  revealTaskFile: (id: number) => invoke<void>("reveal_task_file", { id }),
  getAppVersion: () => invoke<string>("get_app_version"),
  checkUpdate: () => invoke<UpdateCheckResult>("check_update"),
  downloadUpdate: () => invoke<DownloadedUpdate>("download_update"),
  cancelUpdateDownload: () => invoke<boolean>("cancel_update_download"),
  installUpdate: () => invoke<InstallOutcome>("install_update"),
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
};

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

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}

export async function subscribe(handlers: {
  progress: (p: ProgressEvent) => void;
  updated: (t: Task) => void;
  removed: (id: number) => void;
  link: (url: string) => void;
  torrentFile: (path: string) => void;
  bridgeNewTask?: (ev: BridgeNewTaskEvent) => void;
  updateProgress?: (p: UpdateProgress) => void;
}): Promise<UnlistenFn> {
  const jobs: Promise<UnlistenFn>[] = [
    listen<ProgressEvent>("task-progress", (e) => handlers.progress(e.payload)),
    listen<Task>("task-updated", (e) => handlers.updated(e.payload)),
    listen<number>("task-removed", (e) => handlers.removed(e.payload)),
    listen<string>("clipboard-link", (e) => handlers.link(e.payload)),
    listen<string>("torrent-file", (e) => handlers.torrentFile(e.payload)),
  ];
  if (handlers.bridgeNewTask) {
    const onBridge = handlers.bridgeNewTask;
    jobs.push(listen<BridgeNewTaskEvent>("bridge-new-task", (e) => onBridge(e.payload)));
  }
  if (handlers.updateProgress) {
    const onUpdateProgress = handlers.updateProgress;
    jobs.push(listen<UpdateProgress>("update-progress", (e) => onUpdateProgress(e.payload)));
  }
  const offs = await Promise.all(jobs);
  return () => offs.forEach((off) => off());
}
