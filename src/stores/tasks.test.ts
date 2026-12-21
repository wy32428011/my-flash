import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  applyTheme,
  clearLive,
  getLive,
  getTotalSpeed,
  getTotalUpSpeed,
  inView,
  matchesFilters,
  matchesView,
  pushProgress,
  sortTasks,
  subscribeTotal,
  subscribeTotalUp,
  useTasks,
} from "./tasks";
import type { Task } from "../lib/api";

const mk = (id: number, over: Partial<Task> = {}): Task => ({
  id,
  kind: "http",
  url: `http://x/${id}`,
  infoHash: null,
  fileName: `f${id}`,
  dir: "C:/d",
  size: 100,
  downloaded: 0,
  uploaded: 0,
  status: "queued",
  error: null,
  connections: 8,
  trashed: false,
  createdAt: 0,
  completedAt: null,
  category: "other",
  referer: null,
  expectedSha256: null,
  ...over,
});

describe("tasks store", () => {
  beforeEach(() => {
    useTasks.getState().setAll([]);
    useTasks.getState().clearSelection();
    useTasks.getState().setCategory("all");
    useTasks.getState().setSortBy("createdDesc");
    useTasks.getState().setDetailTaskId(null);
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("upserts new tasks on top and updates in place", () => {
    const s = useTasks.getState();
    s.upsert(mk(1));
    s.upsert(mk(2));
    expect(useTasks.getState().order).toEqual([2, 1]);
    s.upsert(mk(1, { status: "completed" }));
    expect(useTasks.getState().order).toEqual([2, 1]);
    expect(useTasks.getState().tasks[1].status).toBe("completed");
  });

  it("removes tasks and cleans selection and detail state", () => {
    const s = useTasks.getState();
    s.upsert(mk(1));
    s.upsert(mk(2));
    s.selectAll([1, 2]);
    s.setDetailTaskId(1);
    s.remove(1);
    expect(useTasks.getState().order).toEqual([2]);
    expect(useTasks.getState().tasks[1]).toBeUndefined();
    expect(useTasks.getState().selectedIds).toEqual([2]);
    expect(useTasks.getState().detailTaskId).toBeNull();
  });

  it("puts seeding tasks in the completed view", () => {
    const seeding = mk(1, { kind: "bt", status: "seeding", infoHash: "a".repeat(40) });
    expect(inView(seeding, "completed")).toBe(true);
    expect(inView(seeding, "downloading")).toBe(false);
    expect(inView(mk(2, { status: "completed" }), "completed")).toBe(true);
    for (const status of ["queued", "downloading", "paused", "error"] as const) {
      expect(inView(mk(3, { status }), "downloading")).toBe(true);
      expect(inView(mk(3, { status }), "completed")).toBe(false);
    }
    expect(inView(mk(4, { status: "seeding", trashed: true }), "completed")).toBe(false);
    expect(inView(mk(4, { status: "seeding", trashed: true }), "trash")).toBe(true);
    expect(inView(mk(5), "settings")).toBe(false);
  });

  it("matches search by name or url", () => {
    const t = mk(1, { fileName: "Movie.MKV", url: "magnet:?xt=urn:btih:abc" });
    expect(matchesView(t, "downloading", "movie")).toBe(true);
    expect(matchesView(t, "downloading", "btih:ABC")).toBe(true);
    expect(matchesView(t, "downloading", "nope")).toBe(false);
  });

  it("filters by view, category, and search query", () => {
    const model = mk(1, { fileName: "Llama.gguf", category: "model", status: "downloading" });
    const video = mk(2, { fileName: "Demo.mp4", category: "video", status: "downloading" });
    const doneModel = mk(3, { fileName: "Qwen.gguf", category: "model", status: "completed" });

    expect(matchesFilters(model, "downloading", "all", "")).toBe(true);
    expect(matchesFilters(model, "downloading", "model", "llama")).toBe(true);
    expect(matchesFilters(model, "downloading", "model", "   ")).toBe(true);
    expect(matchesFilters(video, "downloading", "model", "")).toBe(false);
    expect(matchesFilters(doneModel, "downloading", "model", "")).toBe(false);
    expect(matchesFilters(doneModel, "completed", "model", "qwen")).toBe(true);
  });

  it("sorts tasks without mutating input", () => {
    const items = [
      mk(1, { fileName: "item10.bin", size: 200, createdAt: 10, status: "paused" }),
      mk(2, { fileName: "item2.bin", size: null, createdAt: 30, status: "downloading" }),
      mk(3, { fileName: "alpha.bin", size: 500, createdAt: 20, status: "error" }),
      mk(4, { fileName: "beta.bin", size: 500, createdAt: 25, status: "queued" }),
    ];
    const origOrder = items.map((t) => t.id);

    expect(sortTasks(items, "createdDesc").map((t) => t.id)).toEqual([2, 4, 3, 1]);
    expect(sortTasks(items, "createdAsc").map((t) => t.id)).toEqual([1, 3, 4, 2]);
    expect(sortTasks(items, "nameAsc").map((t) => t.id)).toEqual([3, 4, 2, 1]);
    expect(sortTasks(items, "sizeDesc").map((t) => t.id)).toEqual([4, 3, 1, 2]);
    expect(sortTasks(items, "status").map((t) => t.id)).toEqual([2, 4, 1, 3]);
    expect(items.map((t) => t.id)).toEqual(origOrder);
  });

  it("supports single, multi, range, and select-all selection", () => {
    const s = useTasks.getState();
    const order = [10, 20, 30, 40, 50];

    s.toggleSelect(20);
    expect(useTasks.getState().selectedIds).toEqual([20]);
    expect(useTasks.getState().lastSelectedId).toBe(20);

    s.selectRange(order, 40);
    expect(useTasks.getState().selectedIds).toEqual([20, 30, 40]);
    // anchor stays at 20 so a reverse shift-click pivots from 20
    s.selectRange(order, 10);
    expect(useTasks.getState().selectedIds).toEqual([10, 20]);

    s.toggleSelect(50, true);
    expect(useTasks.getState().selectedIds).toEqual([10, 20, 50]);
    s.toggleSelect(20, true);
    expect(useTasks.getState().selectedIds).toEqual([10, 50]);

    s.selectAll([10, 30, 30]);
    expect(useTasks.getState().selectedIds).toEqual([10, 30]);

    s.clearSelection();
    expect(useTasks.getState().selectedIds).toEqual([]);
    expect(useTasks.getState().lastSelectedId).toBeNull();
  });

  it("queues prefilled urls and torrents and keeps them when dialog already open", () => {
    const s = useTasks.getState();
    s.closeNewTask();
    s.openNewTask("http://a/b");
    s.openNewTask("http://a/c");
    s.openNewTask("http://a/b");
    s.openTorrents(["C:/a.torrent"]);
    s.openTorrents(["C:/a.torrent", "C:/b.torrent"]);
    let st = useTasks.getState();
    expect(st.newTaskOpen).toBe(true);
    expect(st.prefillUrls).toEqual(["http://a/b", "http://a/c"]);
    expect(st.takePrefillUrls()).toEqual(["http://a/b", "http://a/c"]);
    expect(useTasks.getState().prefillUrls).toEqual([]);
    expect(st.prefillTorrents).toEqual(["C:/a.torrent", "C:/b.torrent"]);
    expect(st.takePrefillTorrents()).toEqual(["C:/a.torrent", "C:/b.torrent"]);
    expect(useTasks.getState().prefillTorrents).toEqual([]);
    st.closeNewTask();
    st = useTasks.getState();
    st.openTorrents(["C:/c.torrent"]);
    expect(useTasks.getState().prefillUrls).toEqual([]);
    useTasks.getState().closeNewTask();
  });

  it("queues and clears bridge prefill tasks", () => {
    const s = useTasks.getState();
    const ev = {
      url: "https://example.com/master.m3u8",
      fileName: "video.mp4",
      referer: "https://example.com/",
      mode: "stream" as const,
    };
    s.openBridgeTask(ev);
    expect(useTasks.getState().newTaskOpen).toBe(true);
    expect(useTasks.getState().prefillBridgeTask).toEqual(ev);
    expect(useTasks.getState().takePrefillBridgeTask()).toEqual(ev);
    expect(useTasks.getState().prefillBridgeTask).toBeNull();

    s.openBridgeTask(ev);
    s.closeNewTask();
    expect(useTasks.getState().newTaskOpen).toBe(false);
    expect(useTasks.getState().prefillBridgeTask).toBeNull();
  });

  it("caps speedHistory at 40 samples and tracks download/upload totals", () => {
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
      cb(0);
      return 1;
    });
    const downEvents: number[] = [];
    const upEvents: number[] = [];
    const offDown = subscribeTotal(() => downEvents.push(getTotalSpeed()));
    const offUp = subscribeTotalUp(() => upEvents.push(getTotalUpSpeed()));

    for (let i = 1; i <= 45; i++) {
      pushProgress({
        id: 77,
        downloaded: i * 100,
        speed: i,
        upSpeed: i * 2,
        segments: [{ start: 0, end: 5000, downloaded: i * 100 }],
        activeThreads: 4,
      });
    }
    const entry = getLive(77);
    expect(entry?.speedHistory).toHaveLength(40);
    expect(entry?.speedHistory[0]).toBe(6);
    expect(entry?.speedHistory[39]).toBe(45);
    expect(entry?.activeThreads).toBe(4);
    expect(entry?.segments).toEqual([{ start: 0, end: 5000, downloaded: 4500 }]);

    pushProgress({ id: 78, downloaded: 50, speed: 10, upSpeed: 5 });
    expect(getTotalSpeed()).toBe(55);
    expect(getTotalUpSpeed()).toBe(95);
    expect(downEvents.length).toBeGreaterThan(0);
    expect(upEvents.length).toBeGreaterThan(0);

    clearLive(77);
    clearLive(78);
    expect(getTotalSpeed()).toBe(0);
    expect(getTotalUpSpeed()).toBe(0);
    offDown();
    offUp();
  });

  it("applies theme to documentElement dataset safely", () => {
    const dataset: Record<string, string | undefined> = {};
    vi.stubGlobal("document", { documentElement: { dataset } });

    applyTheme("dark");
    expect(dataset.theme).toBe("dark");
    applyTheme("light");
    expect(dataset.theme).toBe("light");
    applyTheme("system");
    expect("theme" in dataset).toBe(false);
  });
});
