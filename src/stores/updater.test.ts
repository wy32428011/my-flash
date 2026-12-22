import { beforeEach, describe, expect, it, vi } from "vitest";
import type { DownloadedUpdate, InstallOutcome, UpdateCheckResult, UpdateProgress } from "../lib/api";

vi.mock("../lib/api", () => ({
  api: {
    getAppVersion: vi.fn(),
    checkUpdate: vi.fn(),
    downloadUpdate: vi.fn(),
    cancelUpdateDownload: vi.fn(),
    installUpdate: vi.fn(),
    openExternalUrl: vi.fn(),
  },
  errorText: (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e)),
}));

vi.mock("../components/toast", () => ({
  toast: vi.fn(),
}));

import { api } from "../lib/api";
import { toast } from "../components/toast";
import { useUpdater } from "./updater";

const mockedApi = vi.mocked(api);
const mockedToast = vi.mocked(toast);

const mkCheck = (over: Partial<UpdateCheckResult> = {}): UpdateCheckResult => ({
  currentVersion: "0.1.1",
  latestVersion: "0.2.0",
  hasUpdate: true,
  releaseName: "v0.2.0",
  releaseNotes: "## 更新内容\n- 新增自动更新",
  publishedAt: "2026-12-20T08:00:00Z",
  htmlUrl: "https://github.com/wy32428011/my-flash/releases/tag/v0.2.0",
  asset: {
    name: "my-flash_0.2.0_x64-setup.exe",
    downloadUrl: "https://github.com/wy32428011/my-flash/releases/download/v0.2.0/my-flash_0.2.0_x64-setup.exe",
    size: 10_485_760,
    sha256: "abc123",
  },
  ...over,
});

const mkDownloaded = (over: Partial<DownloadedUpdate> = {}): DownloadedUpdate => ({
  version: "0.2.0",
  fileName: "my-flash_0.2.0_x64-setup.exe",
  size: 10_485_760,
  sha256Verified: true,
  ...over,
});

const mkOutcome = (over: Partial<InstallOutcome> = {}): InstallOutcome => ({
  restarted: false,
  message: "安装包已启动，请按提示完成安装",
  ...over,
});

describe("updater store", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useUpdater.setState({
      currentVersion: "",
      status: "idle",
      checkResult: null,
      progress: null,
      downloaded: null,
      error: null,
      dialogOpen: false,
      dismissedVersion: null,
      lastCheckedAt: null,
    });
  });

  it("initializes app version", async () => {
    mockedApi.getAppVersion.mockResolvedValue("0.1.1");
    await useUpdater.getState().initVersion();
    expect(useUpdater.getState().currentVersion).toBe("0.1.1");
  });

  it("opens dialog on manual check when update is available", async () => {
    const res = mkCheck();
    mockedApi.checkUpdate.mockResolvedValue(res);

    await useUpdater.getState().checkUpdate(false);

    const s = useUpdater.getState();
    expect(s.status).toBe("available");
    expect(s.currentVersion).toBe("0.1.1");
    expect(s.checkResult).toEqual(res);
    expect(s.dialogOpen).toBe(true);
    expect(s.error).toBeNull();
    expect(s.lastCheckedAt).not.toBeNull();
    expect(mockedToast).not.toHaveBeenCalled();
  });

  it("toasts without opening dialog on silent check when update is available", async () => {
    const res = mkCheck();
    mockedApi.checkUpdate.mockResolvedValue(res);

    await useUpdater.getState().checkUpdate(true);

    const s = useUpdater.getState();
    expect(s.status).toBe("available");
    expect(s.dialogOpen).toBe(false);
    expect(mockedToast).toHaveBeenCalledWith("发现新版本 v0.2.0，可在左下角或设置中更新");
  });

  it("suppresses silent toast for dismissed version", async () => {
    useUpdater.setState({ dismissedVersion: "0.2.0" });
    mockedApi.checkUpdate.mockResolvedValue(mkCheck({ latestVersion: "0.2.0" }));

    await useUpdater.getState().checkUpdate(true);

    expect(useUpdater.getState().status).toBe("available");
    expect(useUpdater.getState().dialogOpen).toBe(false);
    expect(mockedToast).not.toHaveBeenCalled();
  });

  it("handles up-to-date result for manual and silent checks", async () => {
    const res = mkCheck({ hasUpdate: false, latestVersion: "0.1.1", asset: null });
    mockedApi.checkUpdate.mockResolvedValue(res);

    await useUpdater.getState().checkUpdate(false);
    expect(useUpdater.getState().status).toBe("up-to-date");
    expect(useUpdater.getState().dialogOpen).toBe(false);
    expect(mockedToast).toHaveBeenCalledWith("当前已是最新版本 v0.1.1");

    vi.clearAllMocks();
    await useUpdater.getState().checkUpdate(true);
    expect(useUpdater.getState().status).toBe("up-to-date");
    expect(mockedToast).not.toHaveBeenCalled();
  });

  it("handles check errors differently for manual vs silent checks", async () => {
    mockedApi.checkUpdate.mockRejectedValue(new Error("网络超时"));

    await useUpdater.getState().checkUpdate(true);
    expect(useUpdater.getState().status).toBe("idle");
    expect(useUpdater.getState().error).toBeNull();
    expect(mockedToast).not.toHaveBeenCalled();

    await useUpdater.getState().checkUpdate(false);
    expect(useUpdater.getState().status).toBe("error");
    expect(useUpdater.getState().error).toBe("网络超时");
    expect(mockedToast).toHaveBeenCalledWith("检查更新失败：网络超时");
  });

  it("ignores duplicate check while busy", async () => {
    for (const status of ["checking", "downloading", "verifying", "installing"] as const) {
      useUpdater.setState({ status });
      await useUpdater.getState().checkUpdate(false);
    }
    expect(mockedApi.checkUpdate).not.toHaveBeenCalled();
  });

  it("transitions status via onProgress events", () => {
    const base: Omit<UpdateProgress, "stage"> = {
      version: "0.2.0",
      downloaded: 500,
      total: 1000,
      speed: 250,
    };

    useUpdater.getState().onProgress({ ...base, stage: "downloading" });
    expect(useUpdater.getState().status).toBe("downloading");
    expect(useUpdater.getState().progress?.downloaded).toBe(500);

    useUpdater.getState().onProgress({ ...base, downloaded: 1000, stage: "verifying" });
    expect(useUpdater.getState().status).toBe("verifying");

    useUpdater.getState().onProgress({ ...base, downloaded: 1000, speed: 0, stage: "ready" });
    expect(useUpdater.getState().status).toBe("ready");
  });

  it("downloads and immediately triggers installUpdate on success", async () => {
    const dl = mkDownloaded();
    const outcome = mkOutcome({ restarted: false });
    mockedApi.downloadUpdate.mockResolvedValue(dl);
    mockedApi.installUpdate.mockResolvedValue(outcome);

    await useUpdater.getState().downloadAndInstall();

    expect(mockedApi.downloadUpdate).toHaveBeenCalledTimes(1);
    expect(mockedApi.installUpdate).toHaveBeenCalledTimes(1);
    expect(mockedToast).toHaveBeenCalledWith(outcome.message);
    expect(useUpdater.getState().downloaded).toEqual(dl);
    expect(useUpdater.getState().status).toBe("ready");
  });

  it("keeps installing status when installUpdate restarts app", async () => {
    mockedApi.downloadUpdate.mockResolvedValue(mkDownloaded());
    mockedApi.installUpdate.mockResolvedValue(mkOutcome({ restarted: true, message: "正在重启" }));

    await useUpdater.getState().downloadAndInstall();

    expect(useUpdater.getState().status).toBe("installing");
    expect(mockedToast).toHaveBeenCalledWith("正在重启");
  });

  it("resets cleanly to available when download is cancelled", async () => {
    useUpdater.setState({ checkResult: mkCheck(), status: "available" });
    mockedApi.downloadUpdate.mockRejectedValue(new Error("下载已取消"));

    await useUpdater.getState().downloadAndInstall();

    const s = useUpdater.getState();
    expect(s.status).toBe("available");
    expect(s.progress).toBeNull();
    expect(s.error).toBeNull();
    expect(mockedApi.installUpdate).not.toHaveBeenCalled();
  });

  it("resets cleanly to available when cancelDownload races with download resolve", async () => {
    let resolveDl!: (dl: DownloadedUpdate) => void;
    mockedApi.downloadUpdate.mockImplementation(
      () =>
        new Promise<DownloadedUpdate>((resolve) => {
          resolveDl = resolve;
        }),
    );
    mockedApi.cancelUpdateDownload.mockResolvedValue(true);

    const job = useUpdater.getState().downloadAndInstall();
    await useUpdater.getState().cancelDownload();
    resolveDl(mkDownloaded());
    await job;

    const s = useUpdater.getState();
    expect(s.status).toBe("available");
    expect(s.progress).toBeNull();
    expect(s.error).toBeNull();
    expect(mockedApi.installUpdate).not.toHaveBeenCalled();
  });

  it("sets error state on download failure", async () => {
    useUpdater.setState({ checkResult: mkCheck(), status: "available" });
    mockedApi.downloadUpdate.mockRejectedValue(new Error("SHA-256 校验失败"));

    await useUpdater.getState().downloadAndInstall();

    expect(useUpdater.getState().status).toBe("error");
    expect(useUpdater.getState().error).toBe("SHA-256 校验失败");
    expect(mockedApi.installUpdate).not.toHaveBeenCalled();
  });

  it("records dismissedVersion and closes dialog on dismiss", () => {
    useUpdater.setState({ checkResult: mkCheck({ latestVersion: "0.2.0" }), dialogOpen: true });

    useUpdater.getState().dismiss();

    expect(useUpdater.getState().dismissedVersion).toBe("0.2.0");
    expect(useUpdater.getState().dialogOpen).toBe(false);
  });
});
