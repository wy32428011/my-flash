import { beforeEach, describe, expect, it } from "vitest";
import { inView, matchesView, useTasks } from "./tasks";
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
  ...over,
});

describe("tasks store", () => {
  beforeEach(() => useTasks.getState().setAll([]));

  it("upserts new tasks on top and updates in place", () => {
    const s = useTasks.getState();
    s.upsert(mk(1));
    s.upsert(mk(2));
    expect(useTasks.getState().order).toEqual([2, 1]);
    s.upsert(mk(1, { status: "completed" }));
    expect(useTasks.getState().order).toEqual([2, 1]);
    expect(useTasks.getState().tasks[1].status).toBe("completed");
  });

  it("removes tasks", () => {
    const s = useTasks.getState();
    s.upsert(mk(1));
    s.remove(1);
    expect(useTasks.getState().order).toEqual([]);
    expect(useTasks.getState().tasks[1]).toBeUndefined();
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
});
