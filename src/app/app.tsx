import { useEffect, useState } from "react";
import { getCurrentWebview, type DragDropEvent } from "@tauri-apps/api/webview";
import { api, errorText, subscribe } from "../lib/api";
import { isTorrentPath } from "../lib/format";
import { clearLive, keepsLive, pushProgress, useTasks } from "../stores/tasks";
import { ToastHost, toast } from "../components/toast";
import { Sidebar } from "../components/sidebar";
import { TopBar } from "../features/tasks/top-bar";
import { TaskList } from "../features/tasks/task-list";
import { StatusBar } from "../components/status-bar";
import { NewTaskDialog } from "../features/new-task/new-task-dialog";
import { SettingsPage } from "../features/settings/settings-page";

export function App() {
  const view = useTasks((s) => s.view);
  const [fatal, setFatal] = useState<string | null>(null);

  useEffect(() => {
    const st = useTasks.getState();
    let off: (() => void) | undefined;
    let cancelled = false;

    (async () => {
      try {
        // 先订阅再拉取,避免两者之间的事件丢失
        const un = await subscribe({
          progress: pushProgress,
          updated: (t) => {
            useTasks.getState().upsert(t);
            if (!keepsLive(t.status)) clearLive(t.id);
          },
          removed: (id) => {
            useTasks.getState().remove(id);
            clearLive(id);
          },
          link: (url) => useTasks.getState().openNewTask(url),
          torrentFile: (path) => useTasks.getState().openTorrents([path]),
        });
        if (cancelled) return un();
        off = un;
        const [tasks, settings] = await Promise.all([api.listTasks(), api.getSettings()]);
        st.setAll(tasks);
        st.setSettings(settings);
      } catch (e) {
        setFatal(errorText(e));
      }
    })();

    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  // 拖拽 .torrent 文件到窗口:打开新建任务并预填种子
  const [dragging, setDragging] = useState(false);
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    const onDrag = (e: { payload: DragDropEvent }) => {
      const p = e.payload;
      if (p.type === "enter") setDragging(p.paths.some(isTorrentPath));
      else if (p.type === "leave") setDragging(false);
      else if (p.type === "drop") {
        setDragging(false);
        const torrents = p.paths.filter(isTorrentPath);
        if (torrents.length > 0) useTasks.getState().openTorrents(torrents);
        else if (p.paths.length > 0) toast("仅支持拖入 .torrent 种子文件");
      }
    };
    // 非 Tauri 环境(如浏览器预览)下 getCurrentWebview 会同步抛错,一并忽略
    Promise.resolve()
      .then(() => getCurrentWebview().onDragDropEvent(onDrag))
      .then((un) => {
        if (cancelled) un();
        else off = un;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  if (fatal) {
    return (
      <div className="flex h-full items-center justify-center p-8 text-center" role="alert">
        <div>
          <p className="mb-2 text-lg font-semibold">无法连接到下载引擎</p>
          <p style={{ color: "var(--muted)" }}>{fatal}</p>
        </div>
      </div>
    );
  }

  return (
    <div className="flex h-full">
      <Sidebar />
      <div className="flex min-w-0 flex-1 flex-col">
        {view === "settings" ? (
          <SettingsPage />
        ) : (
          <>
            <TopBar />
            <TaskList />
          </>
        )}
        <StatusBar />
      </div>
      <NewTaskDialog />
      {dragging && (
        <div
          aria-hidden
          className="pointer-events-none fixed inset-3 z-50 flex items-center justify-center rounded-xl text-base font-semibold"
          style={{ border: "2px dashed var(--brand)", background: "rgba(30,110,240,.08)", color: "var(--brand)" }}
        >
          松开以添加种子文件
        </div>
      )}
      <ToastHost />
    </div>
  );
}
