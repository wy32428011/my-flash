import { memo, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  Pause,
  Play,
  FolderOpen,
  File as FileIcon,
  Trash2,
  RotateCcw,
  Pencil,
  Undo2,
  AlertCircle,
  FileArchive,
  FileVideo,
  FileText,
  FileAudio,
  FileImage,
  AppWindow,
  Magnet,
  Square,
} from "lucide-react";
import { api, errorText, type Task } from "../../lib/api";
import { formatBytes, formatEta, formatSpeed, percent } from "../../lib/format";
import { getLive, matchesView, subscribeLive, useTasks } from "../../stores/tasks";
import { toast } from "../../components/toast";

const ROW_H = 76;

function iconFor(task: Task) {
  if (task.kind === "bt") return Magnet;
  const name = task.fileName;
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  if (["zip", "rar", "7z", "tar", "gz", "xz", "bz2"].includes(ext)) return FileArchive;
  if (["mp4", "mkv", "avi", "mov", "flv", "webm", "wmv"].includes(ext)) return FileVideo;
  if (["mp3", "flac", "wav", "aac", "ogg", "m4a"].includes(ext)) return FileAudio;
  if (["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg"].includes(ext)) return FileImage;
  if (["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md"].includes(ext)) return FileText;
  if (["exe", "msi", "dmg", "apk", "iso"].includes(ext)) return AppWindow;
  return FileIcon;
}

const STATUS_TEXT: Record<Task["status"], string> = {
  queued: "排队中",
  downloading: "下载中",
  paused: "已暂停",
  completed: "已完成",
  seeding: "做种中",
  error: "失败",
};

function useLive(id: number) {
  return useSyncExternalStore(
    (l) => subscribeLive(id, l),
    () => getLive(id),
  );
}

const Row = memo(function Row({ task }: { task: Task }) {
  const live = useLive(task.id);
  const [renaming, setRenaming] = useState(false);
  const [draft, setDraft] = useState(task.fileName);

  const downloading = task.status === "downloading";
  const seeding = task.status === "seeding";
  const done = task.status === "completed" || seeding;
  const isBt = task.kind === "bt";
  const downloaded = downloading && live ? live.downloaded : task.downloaded;
  const speed = downloading && live ? live.speed : 0;
  const pct = done ? 100 : percent(downloaded, task.size);
  const Icon = iconFor(task);
  const peers = (downloading || seeding) && live?.peers !== undefined ? ` · ${live.peers} 个节点` : "";

  const run = (p: Promise<unknown>) => p.catch((e) => toast(errorText(e)));

  const submitRename = () => {
    setRenaming(false);
    if (draft.trim() && draft !== task.fileName) void run(api.renameTask(task.id, draft));
  };

  const detail =
    task.status === "error"
      ? task.error ?? "未知错误"
      : seeding
        ? `${formatBytes(task.size ?? downloaded)} · 上传 ${formatSpeed(live?.upSpeed ?? 0)} · 已上传 ${formatBytes(live?.uploaded ?? task.uploaded)}${peers}`
        : task.status === "completed"
          ? `${formatBytes(task.size ?? downloaded)} · ${task.dir}`
          : `${formatBytes(downloaded)} / ${task.size ? formatBytes(task.size) : "未知大小"}${
              downloading ? ` · ${formatSpeed(speed)} · 剩余 ${task.size ? formatEta(task.size - downloaded, speed) : "-"}${peers}` : ""
            }`;

  return (
    <div className="flex items-center gap-3 px-4" style={{ height: ROW_H, borderBottom: "1px solid var(--line)" }}>
      <Icon size={30} aria-hidden style={{ color: "var(--brand)", flexShrink: 0 }} />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          {renaming ? (
            <input
              autoFocus
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={submitRename}
              onKeyDown={(e) => {
                if (e.key === "Enter") submitRename();
                if (e.key === "Escape") setRenaming(false);
              }}
              aria-label="重命名文件"
              className="min-w-0 flex-1 rounded px-1"
              style={{ background: "var(--bg)", border: "1px solid var(--brand)", color: "var(--text)" }}
            />
          ) : (
            <span className="truncate font-medium" title={task.fileName}>
              {task.fileName}
            </span>
          )}
          <span
            className="shrink-0 rounded px-1.5 text-xs"
            style={{
              background: task.status === "error" ? "transparent" : "var(--brand-soft)",
              color: task.status === "error" ? "var(--danger)" : done ? "var(--ok)" : "var(--brand)",
            }}
          >
            {task.status === "error" && <AlertCircle size={12} className="mr-0.5 inline" aria-hidden />}
            {STATUS_TEXT[task.status]}
          </span>
        </div>
        {!done && (
          <div
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(pct)}
            aria-label={`${task.fileName} 下载进度`}
            className="my-1.5 h-1.5 overflow-hidden rounded-full"
            style={{ background: "var(--line)" }}
          >
            <div className="h-full rounded-full" style={{ width: `${pct}%`, background: task.status === "error" ? "var(--danger)" : "var(--brand)" }} />
          </div>
        )}
        <div className="truncate text-xs" style={{ color: task.status === "error" ? "var(--danger)" : "var(--muted)" }} title={detail}>
          {!done && task.size ? `${pct.toFixed(1)}% · ` : ""}
          {detail}
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-1">
        {task.trashed ? (
          <>
            <button className="icon-btn" title="还原" aria-label="还原" onClick={() => run(api.restoreTask(task.id))}>
              <Undo2 size={16} />
            </button>
            <button
              className="icon-btn"
              title="彻底删除"
              aria-label="彻底删除"
              onClick={() => {
                const withFile = done ? window.confirm(`同时删除磁盘上的文件?\n\n${task.fileName}`) : true;
                void run(api.removeTask(task.id, withFile));
              }}
            >
              <Trash2 size={16} />
            </button>
          </>
        ) : (
          <>
            {(task.status === "downloading" || task.status === "queued") && (
              <button className="icon-btn" title="暂停" aria-label="暂停" onClick={() => run(api.pauseTask(task.id))}>
                <Pause size={16} />
              </button>
            )}
            {(task.status === "paused" || task.status === "error") && (
              <button className="icon-btn" title={task.status === "error" ? "重试" : "继续"} aria-label={task.status === "error" ? "重试" : "继续"} onClick={() => run(api.resumeTask(task.id))}>
                <Play size={16} />
              </button>
            )}
            {seeding && (
              <button className="icon-btn" title="停止做种" aria-label="停止做种" onClick={() => run(api.pauseTask(task.id))}>
                <Square size={15} />
              </button>
            )}
            {done && (
              <>
                <button className="icon-btn" title="打开文件" aria-label="打开文件" onClick={() => run(api.openTaskFile(task.id))}>
                  <FileIcon size={16} />
                </button>
                <button className="icon-btn" title="重新下载" aria-label="重新下载" onClick={() => run(api.redownloadTask(task.id))}>
                  <RotateCcw size={16} />
                </button>
              </>
            )}
            <button className="icon-btn" title="打开所在目录" aria-label="打开所在目录" onClick={() => run(api.revealTaskFile(task.id))}>
              <FolderOpen size={16} />
            </button>
            {!isBt && !downloading && task.status !== "queued" && (
              <button
                className="icon-btn"
                title="重命名"
                aria-label="重命名"
                onClick={() => {
                  setDraft(task.fileName);
                  setRenaming(true);
                }}
              >
                <Pencil size={16} />
              </button>
            )}
            <button className="icon-btn" title="删除" aria-label="删除" onClick={() => run(api.removeTask(task.id, false))}>
              <Trash2 size={16} />
            </button>
          </>
        )}
      </div>
    </div>
  );
});

export function TaskList() {
  const order = useTasks((s) => s.order);
  const tasks = useTasks((s) => s.tasks);
  const view = useTasks((s) => s.view);
  const search = useTasks((s) => s.search);
  const parent = useRef<HTMLDivElement>(null);

  const rows = useMemo(
    () => order.map((id) => tasks[id]).filter((t): t is Task => !!t && matchesView(t, view, search.trim())),
    [order, tasks, view, search],
  );

  const virt = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => ROW_H,
    overscan: 8,
  });

  if (rows.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center" style={{ color: "var(--muted)" }}>
        {search ? "没有匹配的任务" : view === "trash" ? "回收站是空的" : view === "completed" ? "还没有完成的任务" : "点击「新建任务」开始下载"}
      </div>
    );
  }

  return (
    <div ref={parent} className="flex-1 overflow-auto" style={{ background: "var(--panel)" }}>
      <div style={{ height: virt.getTotalSize(), position: "relative" }}>
        {virt.getVirtualItems().map((v) => (
          <div key={rows[v.index].id} style={{ position: "absolute", top: 0, left: 0, right: 0, transform: `translateY(${v.start}px)` }}>
            <Row task={rows[v.index]} />
          </div>
        ))}
      </div>
    </div>
  );
}
