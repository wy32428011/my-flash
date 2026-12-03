import { create } from "zustand";
import type { ProgressEvent, Settings, Task } from "../lib/api";

export type View = "downloading" | "completed" | "trash" | "settings";

/** 已完成视图包含做种中的任务;正在下载视图包含 queued/downloading/paused/error。 */
export function inView(t: Task, view: View): boolean {
  if (view === "trash") return t.trashed;
  if (t.trashed) return false;
  const done = t.status === "completed" || t.status === "seeding";
  if (view === "completed") return done;
  if (view === "downloading") return !done;
  return false;
}

/** 视图 + 搜索(文件名或链接,不区分大小写)。 */
export function matchesView(t: Task, view: View, q: string): boolean {
  if (!inView(t, view)) return false;
  if (!q) return true;
  const needle = q.toLowerCase();
  return t.fileName.toLowerCase().includes(needle) || t.url.toLowerCase().includes(needle);
}

interface TasksState {
  tasks: Record<number, Task>;
  order: number[];
  settings: Settings | null;
  view: View;
  search: string;
  newTaskOpen: boolean;
  /** 待新建任务弹窗接收的链接队列(剪贴板/单实例);弹窗读取后调用 takePrefillUrls 清空 */
  prefillUrls: string[];
  /** 待新建任务弹窗接收的 .torrent 路径(拖拽/命令行);弹窗读取后调用 takePrefillTorrents 清空 */
  prefillTorrents: string[];
  setAll: (tasks: Task[]) => void;
  upsert: (t: Task) => void;
  remove: (id: number) => void;
  setSettings: (s: Settings) => void;
  setView: (v: View) => void;
  setSearch: (s: string) => void;
  /** 打开新建任务弹窗并追加链接(弹窗已打开时只追加,不覆盖已填内容) */
  openNewTask: (url?: string) => void;
  takePrefillUrls: () => string[];
  /** 打开新建任务弹窗并追加种子文件(弹窗已打开时只追加,不清空已填内容) */
  openTorrents: (paths: string[]) => void;
  takePrefillTorrents: () => string[];
  closeNewTask: () => void;
}

export const useTasks = create<TasksState>((set, get) => ({
  tasks: {},
  order: [],
  settings: null,
  view: "downloading",
  search: "",
  newTaskOpen: false,
  prefillUrls: [],
  prefillTorrents: [],
  setAll: (list) =>
    set({
      tasks: Object.fromEntries(list.map((t) => [t.id, t])),
      order: list.map((t) => t.id),
    }),
  upsert: (t) =>
    set((s) => ({
      tasks: { ...s.tasks, [t.id]: t },
      order: s.order.includes(t.id) ? s.order : [t.id, ...s.order],
    })),
  remove: (id) =>
    set((s) => {
      const rest = { ...s.tasks };
      delete rest[id];
      return { tasks: rest, order: s.order.filter((x) => x !== id) };
    }),
  setSettings: (settings) => set({ settings }),
  setView: (view) => set({ view }),
  setSearch: (search) => set({ search }),
  openNewTask: (url = "") =>
    set((s) => {
      const base = s.newTaskOpen ? s.prefillUrls : [];
      const trimmed = url.trim();
      return {
        newTaskOpen: true,
        prefillUrls: trimmed && !base.includes(trimmed) ? [...base, trimmed] : base,
        prefillTorrents: s.newTaskOpen ? s.prefillTorrents : [],
      };
    }),
  takePrefillUrls: () => {
    const urls = get().prefillUrls;
    if (urls.length > 0) set({ prefillUrls: [] });
    return urls;
  },
  openTorrents: (paths) =>
    set((s) => ({
      newTaskOpen: true,
      // 弹窗未打开时清掉旧的链接预填,避免带出上次的剪贴板内容
      prefillUrls: s.newTaskOpen ? s.prefillUrls : [],
      prefillTorrents: [...s.prefillTorrents, ...paths.filter((p) => !s.prefillTorrents.includes(p))],
    })),
  takePrefillTorrents: () => {
    const paths = get().prefillTorrents;
    if (paths.length > 0) set({ prefillTorrents: [] });
    return paths;
  },
  closeNewTask: () => set({ newTaskOpen: false, prefillUrls: [], prefillTorrents: [] }),
}));

// 进度/速度高频更新,单独存放,避免触发任务元数据订阅者重渲染。
export interface Live {
  downloaded: number;
  speed: number;
  /** BT:已连接节点数 */
  peers?: number;
  /** BT:上传速度 B/s */
  upSpeed?: number;
  /** BT:累计已上传字节 */
  uploaded?: number;
}

type Listener = () => void;
const live = new Map<number, Live>();
const listeners = new Map<number, Set<Listener>>();
const totalListeners = new Set<Listener>();
let totalSpeed = 0;
const pending = new Map<number, Live>();
let scheduled = false;

function recomputeTotal() {
  let sum = 0;
  for (const v of live.values()) sum += v.speed;
  if (sum !== totalSpeed) {
    totalSpeed = sum;
    totalListeners.forEach((l) => l());
  }
}

function flush() {
  scheduled = false;
  for (const [id, v] of pending) {
    live.set(id, v);
    listeners.get(id)?.forEach((l) => l());
  }
  pending.clear();
  recomputeTotal();
}

/** 合并同一帧内的进度事件,按动画帧批量通知。 */
export function pushProgress(p: ProgressEvent) {
  pending.set(p.id, {
    downloaded: p.downloaded,
    speed: p.speed,
    peers: p.peers,
    upSpeed: p.upSpeed,
    uploaded: p.uploaded,
  });
  if (!scheduled) {
    scheduled = true;
    requestAnimationFrame(flush);
  }
}

/** 是否保留该状态的实时数据(下载中与做种中都会持续推送进度)。 */
export function keepsLive(status: Task["status"]): boolean {
  return status === "downloading" || status === "seeding";
}

/** 任务状态变化后丢弃实时数据(例如暂停后速度应归零)。 */
export function clearLive(id: number) {
  live.delete(id);
  pending.delete(id);
  listeners.get(id)?.forEach((l) => l());
  recomputeTotal();
}

export function getLive(id: number): Live | undefined {
  return live.get(id);
}

export function subscribeLive(id: number, l: Listener): () => void {
  let set = listeners.get(id);
  if (!set) listeners.set(id, (set = new Set()));
  set.add(l);
  return () => {
    set.delete(l);
  };
}

export function subscribeTotal(l: Listener): () => void {
  totalListeners.add(l);
  return () => {
    totalListeners.delete(l);
  };
}

export function getTotalSpeed(): number {
  return totalSpeed;
}
