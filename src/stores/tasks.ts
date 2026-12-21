import { create } from "zustand";
import type {
  BridgeNewTaskEvent,
  Category,
  ProgressEvent,
  SegmentProgress,
  Settings,
  Task,
  ThemeMode,
} from "../lib/api";

export type View = "downloading" | "completed" | "trash" | "settings";

export type SortBy = "createdDesc" | "createdAsc" | "nameAsc" | "sizeDesc" | "status";

const STATUS_RANK: Record<Task["status"], number> = {
  downloading: 0,
  queued: 1,
  paused: 2,
  error: 3,
  seeding: 4,
  completed: 5,
};

const SPEED_HISTORY_LIMIT = 40;

/** 更新文档根节点 data-theme 属性;system 时交由系统媒体查询决定。 */
export function applyTheme(theme: ThemeMode): void {
  if (typeof document === "undefined") return;
  if (theme === "light" || theme === "dark") {
    document.documentElement.dataset.theme = theme;
  } else {
    delete document.documentElement.dataset.theme;
  }
}

/** 已完成视图包含做种中的任务;正在下载视图包含 queued/downloading/paused/error。 */
export function inView(t: Task, view: View): boolean {
  if (view === "trash") return t.trashed;
  if (t.trashed) return false;
  const done = t.status === "completed" || t.status === "seeding";
  if (view === "completed") return done;
  if (view === "downloading") return !done;
  return false;
}

/** 视图 + 分类 + 搜索(文件名或链接,不区分大小写)。 */
export function matchesFilters(t: Task, view: View, category: Category | "all", q: string): boolean {
  if (!inView(t, view)) return false;
  if (category !== "all" && t.category !== category) return false;
  const needle = q.trim().toLowerCase();
  if (!needle) return true;
  return t.fileName.toLowerCase().includes(needle) || t.url.toLowerCase().includes(needle);
}

/** 视图 + 搜索(文件名或链接,不区分大小写)。 */
export function matchesView(t: Task, view: View, q: string): boolean {
  return matchesFilters(t, view, "all", q);
}

/** 按指定策略返回新排序数组,不修改原数组。 */
export function sortTasks(list: Task[], sortBy: SortBy): Task[] {
  const out = [...list];
  out.sort((a, b) => {
    switch (sortBy) {
      case "createdDesc":
        return b.createdAt - a.createdAt || b.id - a.id;
      case "createdAsc":
        return a.createdAt - b.createdAt || a.id - b.id;
      case "nameAsc":
        return (
          a.fileName.localeCompare(b.fileName, undefined, { numeric: true, sensitivity: "base" }) ||
          a.id - b.id
        );
      case "sizeDesc":
        return (b.size ?? -1) - (a.size ?? -1) || b.createdAt - a.createdAt || b.id - a.id;
      case "status":
        return (
          STATUS_RANK[a.status] - STATUS_RANK[b.status] ||
          b.createdAt - a.createdAt ||
          b.id - a.id
        );
    }
  });
  return out;
}

interface TasksState {
  tasks: Record<number, Task>;
  order: number[];
  settings: Settings | null;
  view: View;
  category: Category | "all";
  sortBy: SortBy;
  search: string;
  selectedIds: number[];
  lastSelectedId: number | null;
  detailTaskId: number | null;
  newTaskOpen: boolean;
  /** 待新建任务弹窗接收的链接队列(剪贴板/单实例);弹窗读取后调用 takePrefillUrls 清空 */
  prefillUrls: string[];
  /** 待新建任务弹窗接收的 .torrent 路径(拖拽/命令行);弹窗读取后调用 takePrefillTorrents 清空 */
  prefillTorrents: string[];
  /** 待新建任务弹窗接收的浏览器扩展桥接任务;弹窗读取后调用 takePrefillBridgeTask 清空 */
  prefillBridgeTask: BridgeNewTaskEvent | null;
  setAll: (tasks: Task[]) => void;
  upsert: (t: Task) => void;
  remove: (id: number) => void;
  setSettings: (s: Settings) => void;
  setView: (v: View) => void;
  setCategory: (category: Category | "all") => void;
  setSortBy: (sortBy: SortBy) => void;
  setSearch: (s: string) => void;
  toggleSelect: (id: number, multi?: boolean) => void;
  selectRange: (idsInOrder: number[], id: number) => void;
  selectAll: (ids: number[]) => void;
  clearSelection: () => void;
  setDetailTaskId: (id: number | null) => void;
  /** 打开新建任务弹窗并追加链接(弹窗已打开时只追加,不覆盖已填内容) */
  openNewTask: (url?: string) => void;
  takePrefillUrls: () => string[];
  /** 打开新建任务弹窗并追加种子文件(弹窗已打开时只追加,不清空已填内容) */
  openTorrents: (paths: string[]) => void;
  takePrefillTorrents: () => string[];
  /** 打开新建任务弹窗并写入浏览器扩展桥接预填信息 */
  openBridgeTask: (ev: BridgeNewTaskEvent) => void;
  takePrefillBridgeTask: () => BridgeNewTaskEvent | null;
  closeNewTask: () => void;
}

export const useTasks = create<TasksState>((set, get) => ({
  tasks: {},
  order: [],
  settings: null,
  view: "downloading",
  category: "all",
  sortBy: "createdDesc",
  search: "",
  selectedIds: [],
  lastSelectedId: null,
  detailTaskId: null,
  newTaskOpen: false,
  prefillUrls: [],
  prefillTorrents: [],
  prefillBridgeTask: null,
  setAll: (list) => {
    const tasks = Object.fromEntries(list.map((t) => [t.id, t]));
    set((s) => {
      const selectedIds = s.selectedIds.filter((id) => id in tasks);
      return {
        tasks,
        order: list.map((t) => t.id),
        selectedIds,
        lastSelectedId:
          s.lastSelectedId !== null && s.lastSelectedId in tasks ? s.lastSelectedId : null,
        detailTaskId: s.detailTaskId !== null && s.detailTaskId in tasks ? s.detailTaskId : null,
      };
    });
  },
  upsert: (t) =>
    set((s) => ({
      tasks: { ...s.tasks, [t.id]: t },
      order: s.order.includes(t.id) ? s.order : [t.id, ...s.order],
    })),
  remove: (id) =>
    set((s) => {
      const rest = { ...s.tasks };
      delete rest[id];
      const selectedIds = s.selectedIds.filter((x) => x !== id);
      return {
        tasks: rest,
        order: s.order.filter((x) => x !== id),
        selectedIds,
        lastSelectedId: s.lastSelectedId === id ? null : s.lastSelectedId,
        detailTaskId: s.detailTaskId === id ? null : s.detailTaskId,
      };
    }),
  setSettings: (settings) => set({ settings }),
  setView: (view) => set({ view }),
  setCategory: (category) => set({ category }),
  setSortBy: (sortBy) => set({ sortBy }),
  setSearch: (search) => set({ search }),
  toggleSelect: (id, multi = false) =>
    set((s) => {
      if (!multi) {
        return { selectedIds: [id], lastSelectedId: id };
      }
      const exists = s.selectedIds.includes(id);
      if (exists) {
        const selectedIds = s.selectedIds.filter((x) => x !== id);
        return {
          selectedIds,
          lastSelectedId: s.lastSelectedId === id ? (selectedIds[selectedIds.length - 1] ?? null) : s.lastSelectedId,
        };
      }
      return { selectedIds: [...s.selectedIds, id], lastSelectedId: id };
    }),
  selectRange: (idsInOrder, id) =>
    set((s) => {
      const targetIdx = idsInOrder.indexOf(id);
      if (targetIdx === -1) return s;
      const anchorId = s.lastSelectedId;
      const anchorIdx = anchorId !== null ? idsInOrder.indexOf(anchorId) : -1;
      if (anchorIdx === -1) {
        return { selectedIds: [id], lastSelectedId: id };
      }
      const start = Math.min(anchorIdx, targetIdx);
      const end = Math.max(anchorIdx, targetIdx);
      const range = Array.from(new Set(idsInOrder.slice(start, end + 1)));
      return { selectedIds: range, lastSelectedId: anchorId };
    }),
  selectAll: (ids) => {
    const unique = Array.from(new Set(ids));
    set({
      selectedIds: unique,
      lastSelectedId: unique.length > 0 ? unique[unique.length - 1] : null,
    });
  },
  clearSelection: () => set({ selectedIds: [], lastSelectedId: null }),
  setDetailTaskId: (detailTaskId) => set({ detailTaskId }),
  openNewTask: (url = "") =>
    set((s) => {
      const base = s.newTaskOpen ? s.prefillUrls : [];
      const trimmed = url.trim();
      return {
        newTaskOpen: true,
        prefillUrls: trimmed && !base.includes(trimmed) ? [...base, trimmed] : base,
        prefillTorrents: s.newTaskOpen ? s.prefillTorrents : [],
        prefillBridgeTask: s.newTaskOpen ? s.prefillBridgeTask : null,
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
      prefillBridgeTask: s.newTaskOpen ? s.prefillBridgeTask : null,
    })),
  takePrefillTorrents: () => {
    const paths = get().prefillTorrents;
    if (paths.length > 0) set({ prefillTorrents: [] });
    return paths;
  },
  openBridgeTask: (ev) =>
    set((s) => ({
      newTaskOpen: true,
      prefillUrls: s.newTaskOpen ? s.prefillUrls : [],
      prefillTorrents: s.newTaskOpen ? s.prefillTorrents : [],
      prefillBridgeTask: ev,
    })),
  takePrefillBridgeTask: () => {
    const ev = get().prefillBridgeTask;
    if (ev !== null) set({ prefillBridgeTask: null });
    return ev;
  },
  closeNewTask: () =>
    set({ newTaskOpen: false, prefillUrls: [], prefillTorrents: [], prefillBridgeTask: null }),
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
  /** HTTP 多段下载:各分段实时进度 */
  segments?: SegmentProgress[];
  /** HTTP 多段下载:当前活跃线程数 */
  activeThreads?: number;
  /** 最近 40 个下载速度采样点(B/s) */
  speedHistory: number[];
}

type Listener = () => void;
const live = new Map<number, Live>();
const listeners = new Map<number, Set<Listener>>();
const totalListeners = new Set<Listener>();
const totalUpListeners = new Set<Listener>();
let totalSpeed = 0;
let totalUpSpeed = 0;
const pending = new Map<number, Live>();
let scheduled = false;

function recomputeTotal() {
  let downSum = 0;
  let upSum = 0;
  for (const v of live.values()) {
    downSum += v.speed;
    upSum += v.upSpeed ?? 0;
  }
  if (downSum !== totalSpeed) {
    totalSpeed = downSum;
    totalListeners.forEach((l) => l());
  }
  if (upSum !== totalUpSpeed) {
    totalUpSpeed = upSum;
    totalUpListeners.forEach((l) => l());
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
  const prev = pending.get(p.id) ?? live.get(p.id);
  const nextHistory = prev ? [...prev.speedHistory, p.speed] : [p.speed];
  const speedHistory =
    nextHistory.length > SPEED_HISTORY_LIMIT
      ? nextHistory.slice(-SPEED_HISTORY_LIMIT)
      : nextHistory;
  pending.set(p.id, {
    downloaded: p.downloaded,
    speed: p.speed,
    peers: p.peers,
    upSpeed: p.upSpeed,
    uploaded: p.uploaded,
    segments: p.segments ?? prev?.segments,
    activeThreads: p.activeThreads ?? prev?.activeThreads,
    speedHistory,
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

export function subscribeTotalUp(l: Listener): () => void {
  totalUpListeners.add(l);
  return () => {
    totalUpListeners.delete(l);
  };
}

export function getTotalUpSpeed(): number {
  return totalUpSpeed;
}
