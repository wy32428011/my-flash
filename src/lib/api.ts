import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type TaskStatus = "queued" | "downloading" | "paused" | "completed" | "seeding" | "error";

export type TaskKind = "http" | "bt";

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
}

export interface Probe {
  url: string;
  size: number | null;
  acceptRanges: boolean;
  etag: string | null;
  fileName: string;
}

export interface NewItem {
  url: string;
  dir?: string;
  fileName?: string;
  connections?: number;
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
  probeUrl: (url: string) => invoke<Probe>("probe_url", { url }),
  addTasks: (items: NewItem[]) => invoke<AddResult[]>("add_tasks", { items }),
  pauseTask: (id: number) => invoke<void>("pause_task", { id }),
  resumeTask: (id: number) => invoke<void>("resume_task", { id }),
  pauseAll: () => invoke<void>("pause_all"),
  resumeAll: () => invoke<void>("resume_all"),
  redownloadTask: (id: number) => invoke<void>("redownload_task", { id }),
  removeTask: (id: number, deleteFile: boolean) =>
    invoke<void>("remove_task", { id, deleteFile }),
  restoreTask: (id: number) => invoke<void>("restore_task", { id }),
  renameTask: (id: number, name: string) => invoke<void>("rename_task", { id, name }),
  inspectTorrent: (source: TorrentSource) => invoke<TorrentInfo>("inspect_torrent", { source }),
  addTorrent: (req: AddTorrentReq) => invoke<Task>("add_torrent", { req }),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  openTaskFile: (id: number) => invoke<void>("open_task_file", { id }),
  revealTaskFile: (id: number) => invoke<void>("reveal_task_file", { id }),
};

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : String(e);
}

export async function subscribe(handlers: {
  progress: (p: ProgressEvent) => void;
  updated: (t: Task) => void;
  removed: (id: number) => void;
  link: (url: string) => void;
  torrentFile: (path: string) => void;
}): Promise<UnlistenFn> {
  const offs = await Promise.all([
    listen<ProgressEvent>("task-progress", (e) => handlers.progress(e.payload)),
    listen<Task>("task-updated", (e) => handlers.updated(e.payload)),
    listen<number>("task-removed", (e) => handlers.removed(e.payload)),
    listen<string>("clipboard-link", (e) => handlers.link(e.payload)),
    listen<string>("torrent-file", (e) => handlers.torrentFile(e.payload)),
  ]);
  return () => offs.forEach((off) => off());
}
