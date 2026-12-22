import { create } from "zustand";
import { api, errorText, type DownloadedUpdate, type UpdateCheckResult, type UpdateProgress } from "../lib/api";
import { toast } from "../components/toast";

export type UpdaterStatus =
  | "idle"
  | "checking"
  | "up-to-date"
  | "available"
  | "downloading"
  | "verifying"
  | "ready"
  | "installing"
  | "error";

interface UpdaterState {
  currentVersion: string;
  status: UpdaterStatus;
  checkResult: UpdateCheckResult | null;
  progress: UpdateProgress | null;
  downloaded: DownloadedUpdate | null;
  error: string | null;
  dialogOpen: boolean;
  dismissedVersion: string | null;
  lastCheckedAt: number | null;
  initVersion: () => Promise<void>;
  checkUpdate: (silent?: boolean) => Promise<void>;
  downloadAndInstall: () => Promise<void>;
  cancelDownload: () => Promise<void>;
  installNow: () => Promise<void>;
  onProgress: (p: UpdateProgress) => void;
  openDialog: () => void;
  closeDialog: () => void;
  dismiss: () => void;
}

const BUSY_CHECK_STATUSES = new Set<UpdaterStatus>(["checking", "downloading", "verifying", "installing"]);
const BUSY_DL_STATUSES = new Set<UpdaterStatus>(["downloading", "verifying", "installing"]);

let cancelRequested = false;

export const useUpdater = create<UpdaterState>((set, get) => ({
  currentVersion: "",
  status: "idle",
  checkResult: null,
  progress: null,
  downloaded: null,
  error: null,
  dialogOpen: false,
  dismissedVersion: null,
  lastCheckedAt: null,

  initVersion: async () => {
    try {
      const version = await api.getAppVersion();
      set({ currentVersion: version });
    } catch {
      // 非 Tauri 环境或获取失败时保持空字符串,避免影响主流程
    }
  },

  checkUpdate: async (silent = false) => {
    if (BUSY_CHECK_STATUSES.has(get().status)) return;
    set(silent ? { status: "checking" } : { status: "checking", error: null });
    try {
      const res = await api.checkUpdate();
      const now = Date.now();
      if (res.hasUpdate) {
        const dismissed = get().dismissedVersion === res.latestVersion;
        set((s) => ({
          status: "available",
          currentVersion: res.currentVersion,
          checkResult: res,
          progress: null,
          downloaded: null,
          error: null,
          lastCheckedAt: now,
          dialogOpen: silent ? s.dialogOpen : true,
        }));
        if (silent && !dismissed) {
          toast(`发现新版本 v${res.latestVersion}，可在左下角或设置中更新`);
        }
      } else {
        set({
          status: "up-to-date",
          currentVersion: res.currentVersion,
          checkResult: res,
          progress: null,
          downloaded: null,
          error: null,
          lastCheckedAt: now,
        });
        if (!silent) {
          toast(`当前已是最新版本 v${res.currentVersion}`);
        }
      }
    } catch (e) {
      if (silent) {
        set({ status: "idle" });
      } else {
        const msg = errorText(e);
        set({ status: "error", error: msg });
        toast(`检查更新失败：${msg}`);
      }
    }
  },

  downloadAndInstall: async () => {
    if (BUSY_DL_STATUSES.has(get().status)) return;
    cancelRequested = false;
    set({ status: "downloading", error: null, progress: null, downloaded: null });
    try {
      const downloaded = await api.downloadUpdate();
      if (cancelRequested) {
        cancelRequested = false;
        set({ status: "available", progress: null, downloaded: null, error: null });
        return;
      }
      set({ downloaded, status: "ready" });
      await get().installNow();
    } catch (e) {
      const msg = errorText(e);
      if (cancelRequested || msg.includes("已取消")) {
        cancelRequested = false;
        set({ status: "available", progress: null, downloaded: null, error: null });
      } else {
        set({ status: "error", error: msg });
      }
    }
  },

  cancelDownload: async () => {
    cancelRequested = true;
    try {
      const cancelled = await api.cancelUpdateDownload();
      if (!cancelled) {
        cancelRequested = false;
      }
    } catch (e) {
      cancelRequested = false;
      toast(`取消下载失败：${errorText(e)}`);
    }
  },

  installNow: async () => {
    if (get().status === "installing") return;
    set({ status: "installing", error: null });
    try {
      const outcome = await api.installUpdate();
      toast(outcome.message);
      if (!outcome.restarted) {
        set({ status: "ready" });
      }
    } catch (e) {
      set({ status: "error", error: errorText(e) });
    }
  },

  onProgress: (p) => {
    if (cancelRequested || get().status === "installing") return;
    set({ progress: p, status: p.stage });
  },

  openDialog: () => set({ dialogOpen: true }),
  closeDialog: () => set({ dialogOpen: false }),
  dismiss: () =>
    set((s) => ({
      dismissedVersion: s.checkResult?.latestVersion ?? null,
      dialogOpen: false,
    })),
}));
