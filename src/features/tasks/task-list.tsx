import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
} from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  AlertCircle,
  AppWindow,
  Clapperboard,
  Copy,
  Cpu,
  File as FileIcon,
  FileArchive,
  FileAudio,
  FileImage,
  FileText,
  FileVideo,
  FolderOpen,
  Info,
  Magnet,
  Pause,
  Pencil,
  Play,
  Radio,
  RotateCcw,
  ShieldCheck,
  Square,
  Trash2,
  Undo2,
} from "lucide-react";
import { api, errorText, type SegmentProgress, type Task } from "../../lib/api";
import {
  categoryLabel,
  formatBytes,
  formatEta,
  formatSpeed,
  isHuggingFaceUrl,
  percent,
} from "../../lib/format";
import {
  getLive,
  matchesFilters,
  sortTasks,
  subscribeLive,
  useTasks,
} from "../../stores/tasks";
import { toast } from "../../components/toast";

const ROW_H = 82;
const MENU_MARGIN = 8;

const STATUS_TEXT: Record<Task["status"], string> = {
  queued: "排队中",
  downloading: "下载中",
  paused: "已暂停",
  completed: "已完成",
  seeding: "做种中",
  error: "失败",
};

interface BadgeSpec {
  label: string;
  color: string;
  bg: string;
  title: string;
}

function getBadges(task: Task): BadgeSpec[] {
  const badges: BadgeSpec[] = [];
  if (isHuggingFaceUrl(task.url)) {
    badges.push({
      label: "HF",
      color: "var(--badge-hf)",
      bg: "var(--badge-hf-soft)",
      title: "HuggingFace 来源",
    });
  }
  if (task.kind === "hls") {
    badges.push({
      label: "HLS",
      color: "var(--badge-hls)",
      bg: "var(--badge-hls-soft)",
      title: "流媒体任务",
    });
  } else if (task.kind === "video") {
    badges.push({
      label: "VIDEO",
      color: "var(--badge-video)",
      bg: "var(--badge-video-soft)",
      title: "在线视频解析任务",
    });
  } else if (task.kind === "bt") {
    badges.push({
      label: "BT",
      color: "var(--badge-bt)",
      bg: "var(--badge-bt-soft)",
      title: "BitTorrent / 磁力任务",
    });
  } else if (task.connections > 1) {
    badges.push({
      label: `${task.connections}T`,
      color: "var(--brand)",
      bg: "var(--brand-soft)",
      title: `${task.connections} 线程并发`,
    });
  }
  return badges;
}

function iconFor(task: Task) {
  if (task.kind === "bt") return Magnet;
  if (task.kind === "hls") return Radio;
  if (task.kind === "video") return Clapperboard;
  if (task.category === "model") return Cpu;
  const ext = task.fileName.split(".").pop()?.toLowerCase() ?? "";
  if (["zip", "rar", "7z", "tar", "gz", "xz", "bz2"].includes(ext)) return FileArchive;
  if (["mp4", "mkv", "avi", "mov", "flv", "webm", "wmv"].includes(ext)) return FileVideo;
  if (["mp3", "flac", "wav", "aac", "ogg", "m4a"].includes(ext)) return FileAudio;
  if (["jpg", "jpeg", "png", "gif", "webp", "bmp", "svg"].includes(ext)) return FileImage;
  if (["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md"].includes(ext)) return FileText;
  if (["exe", "msi", "dmg", "apk", "iso"].includes(ext)) return AppWindow;
  return FileIcon;
}

function useLive(id: number) {
  return useSyncExternalStore(
    (l) => subscribeLive(id, l),
    () => getLive(id),
  );
}

async function copyText(text: string, message: string) {
  try {
    await navigator.clipboard.writeText(text);
    toast(message);
  } catch (e) {
    toast(`复制失败：${errorText(e)}`);
  }
}

function confirmRemoveTrashed(task: Task): boolean {
  const done = task.status === "completed" || task.status === "seeding";
  return done ? window.confirm(`同时删除磁盘上的文件?\n\n${task.fileName}`) : true;
}

function SegmentedMiniBar({
  segments,
  size,
  label,
  pct,
}: {
  segments: SegmentProgress[];
  size: number | null;
  label: string;
  pct: number;
}) {
  const maxEnd = segments.reduce((m, s) => (s.end > m ? s.end : m), 0);
  const total = size && size > 0 ? size : Math.max(maxEnd + 1, 1);

  return (
    <div
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(pct)}
      aria-label={label}
      className="relative my-1.5 h-1.5 overflow-hidden rounded-full"
      style={{ background: "var(--line)" }}
    >
      {segments.map((seg, i) => {
        const segLen = seg.end >= seg.start ? seg.end - seg.start + 1 : 0;
        if (segLen <= 0) return null;
        const leftPct = Math.min(100, Math.max(0, (seg.start / total) * 100));
        const widthPct = Math.min(100 - leftPct, Math.max(0, (segLen / total) * 100));
        const fillPct = Math.min(100, Math.max(0, (seg.downloaded / segLen) * 100));
        const segDone = fillPct >= 99.95;
        return (
          <div
            key={`${seg.start}-${seg.end}-${i}`}
            style={{
              position: "absolute",
              top: 0,
              bottom: 0,
              left: `${leftPct}%`,
              width: `${widthPct}%`,
              borderRight: i < segments.length - 1 ? "1px solid var(--panel)" : undefined,
              boxSizing: "border-box",
            }}
          >
            <div
              style={{
                height: "100%",
                width: `${fillPct}%`,
                background: segDone ? "var(--ok)" : "var(--brand)",
              }}
            />
          </div>
        );
      })}
    </div>
  );
}

interface RowProps {
  task: Task;
  isRenameRequested: boolean;
  onClearRenameRequest: () => void;
  onSelectClick: (id: number, e: { shiftKey: boolean; ctrlKey: boolean; metaKey: boolean }, isCheckbox: boolean) => void;
  onOpenContextMenu: (taskId: number, x: number, y: number) => void;
}

const Row = memo(function Row({
  task,
  isRenameRequested,
  onClearRenameRequest,
  onSelectClick,
  onOpenContextMenu,
}: RowProps) {
  const live = useLive(task.id);
  const selected = useTasks((s) => s.selectedIds.includes(task.id));
  const setDetailTaskId = useTasks((s) => s.setDetailTaskId);
  const [renaming, setRenaming] = useState(false);
  const [draft, setDraft] = useState(task.fileName);
  const renameSettledRef = useRef(false);

  const downloading = task.status === "downloading";
  const seeding = task.status === "seeding";
  const done = task.status === "completed" || seeding;
  const isBt = task.kind === "bt";
  const canRename = !isBt && !downloading && task.status !== "queued";

  useEffect(() => {
    if (isRenameRequested) {
      onClearRenameRequest();
      if (canRename && !task.trashed) {
        renameSettledRef.current = false;
        setDraft(task.fileName);
        setRenaming(true);
      }
    }
  }, [isRenameRequested, onClearRenameRequest, canRename, task.trashed, task.fileName]);

  const downloaded = downloading && live ? live.downloaded : task.downloaded;
  const speed = downloading && live ? live.speed : 0;
  const pct = done ? 100 : percent(downloaded, task.size);
  const Icon = iconFor(task);
  const badges = getBadges(task);
  const segments = live?.segments;
  const showSegmentedBar = downloading && segments !== undefined && segments.length > 1;
  const activeThreads =
    downloading && live?.activeThreads !== undefined && live.activeThreads > 0
      ? ` · ${live.activeThreads} 线程`
      : "";
  const peers = (downloading || seeding) && live?.peers !== undefined ? ` · ${live.peers} 个节点` : "";

  const run = (p: Promise<unknown>) => p.catch((e) => toast(errorText(e)));

  const startRename = () => {
    renameSettledRef.current = false;
    setDraft(task.fileName);
    setRenaming(true);
  };

  const commitRename = () => {
    if (renameSettledRef.current) return;
    renameSettledRef.current = true;
    setRenaming(false);
    const trimmed = draft.trim();
    if (trimmed && trimmed !== task.fileName) {
      void run(api.renameTask(task.id, trimmed));
    }
  };

  const cancelRename = () => {
    renameSettledRef.current = true;
    setRenaming(false);
  };

  const statusColor =
    task.status === "error"
      ? "var(--danger)"
      : done
        ? "var(--ok)"
        : task.status === "paused"
          ? "var(--warn)"
          : "var(--brand)";
  const statusBg =
    task.status === "error"
      ? "transparent"
      : task.status === "paused"
        ? "var(--warn-soft)"
        : "var(--brand-soft)";

  const detail =
    task.status === "error"
      ? (task.error ?? "未知错误")
      : seeding
        ? `${formatBytes(task.size ?? downloaded)} · 上传 ${formatSpeed(live?.upSpeed ?? 0)} · 已上传 ${formatBytes(live?.uploaded ?? task.uploaded)}${peers}`
        : task.status === "completed"
          ? `${formatBytes(task.size ?? downloaded)} · ${task.dir}`
          : `${formatBytes(downloaded)} / ${task.size ? formatBytes(task.size) : "未知大小"}${
              downloading
                ? ` · ${formatSpeed(speed)} · 剩余 ${task.size ? formatEta(task.size - downloaded, speed) : "-"}${activeThreads}${peers}`
                : ""
            }`;

  return (
    <div
      role="row"
      aria-selected={selected}
      onClick={(e) => {
        if ((e.target as HTMLElement).closest("button,input")) return;
        onSelectClick(task.id, e, false);
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        onOpenContextMenu(task.id, e.clientX, e.clientY);
      }}
      className="flex items-center gap-2.5 px-4 transition-colors hover:bg-[var(--panel-hover)]"
      style={{
        height: ROW_H,
        borderBottom: "1px solid var(--line)",
        background: selected ? "var(--brand-soft)" : undefined,
      }}
    >
      <input
        type="checkbox"
        checked={selected}
        aria-label={`选择 ${task.fileName}`}
        onChange={() => undefined}
        onClick={(e) => {
          e.stopPropagation();
          onSelectClick(task.id, e, true);
        }}
        className="h-4 w-4 shrink-0 cursor-pointer accent-[var(--brand)]"
      />

      <Icon size={28} aria-hidden style={{ color: "var(--brand)", flexShrink: 0 }} />

      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          {renaming ? (
            <input
              autoFocus
              value={draft}
              onClick={(e) => e.stopPropagation()}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={commitRename}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (e.key === "Enter") commitRename();
                if (e.key === "Escape") cancelRename();
              }}
              aria-label="重命名文件"
              className="min-w-0 flex-1 rounded px-1.5 py-0.5 text-sm"
              style={{
                background: "var(--bg)",
                border: "1px solid var(--brand)",
                color: "var(--text)",
              }}
            />
          ) : (
            <span className="min-w-0 truncate font-medium" title={task.fileName}>
              {task.fileName}
            </span>
          )}

          {badges.map((b) => (
            <span
              key={b.label}
              title={b.title}
              className="shrink-0 rounded px-1.5 py-0.5 text-[11px] leading-none font-semibold"
              style={{ background: b.bg, color: b.color }}
            >
              {b.label}
            </span>
          ))}

          <span
            className="shrink-0 rounded px-1.5 py-0.5 text-[11px] leading-none"
            style={{
              background: "var(--bg)",
              border: "1px solid var(--line)",
              color: "var(--muted)",
            }}
          >
            {categoryLabel(task.category)}
          </span>

          <span
            className="shrink-0 rounded px-1.5 py-0.5 text-[11px] leading-none font-medium"
            style={{ background: statusBg, color: statusColor }}
          >
            {task.status === "error" && <AlertCircle size={11} className="mr-0.5 inline align-[-1px]" aria-hidden />}
            {STATUS_TEXT[task.status]}
          </span>
        </div>

        {!done &&
          (showSegmentedBar ? (
            <SegmentedMiniBar
              segments={segments}
              size={task.size}
              label={`${task.fileName} 下载进度`}
              pct={pct}
            />
          ) : (
            <div
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.round(pct)}
              aria-label={`${task.fileName} 下载进度`}
              className="my-1.5 h-1.5 overflow-hidden rounded-full"
              style={{ background: "var(--line)" }}
            >
              <div
                className="h-full rounded-full"
                style={{
                  width: `${pct}%`,
                  background: task.status === "error" ? "var(--danger)" : "var(--brand)",
                }}
              />
            </div>
          ))}

        <div
          className="truncate text-xs tabular-nums"
          style={{ color: task.status === "error" ? "var(--danger)" : "var(--muted)" }}
          title={detail}
        >
          {!done && task.size ? `${pct.toFixed(1)}% · ` : ""}
          {detail}
        </div>
      </div>

      <div className="flex shrink-0 items-center gap-0.5" onClick={(e) => e.stopPropagation()}>
        {task.trashed ? (
          <>
            <button
              type="button"
              className="icon-btn"
              title="还原"
              aria-label="还原"
              onClick={() => void run(api.restoreTask(task.id))}
            >
              <Undo2 size={15} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title="详情"
              aria-label="详情"
              onClick={() => setDetailTaskId(task.id)}
            >
              <Info size={15} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title="彻底删除"
              aria-label="彻底删除"
              onClick={() => {
                const withFile = confirmRemoveTrashed(task);
                void run(api.removeTask(task.id, withFile));
              }}
            >
              <Trash2 size={15} />
            </button>
          </>
        ) : (
          <>
            {(task.status === "downloading" || task.status === "queued") && (
              <button
                type="button"
                className="icon-btn"
                title="暂停"
                aria-label="暂停"
                onClick={() => void run(api.pauseTask(task.id))}
              >
                <Pause size={15} />
              </button>
            )}
            {(task.status === "paused" || task.status === "error") && (
              <button
                type="button"
                className="icon-btn"
                title={task.status === "error" ? "重试" : "继续"}
                aria-label={task.status === "error" ? "重试" : "继续"}
                onClick={() => void run(api.resumeTask(task.id))}
              >
                <Play size={15} />
              </button>
            )}
            {seeding && (
              <button
                type="button"
                className="icon-btn"
                title="停止做种"
                aria-label="停止做种"
                onClick={() => void run(api.pauseTask(task.id))}
              >
                <Square size={14} />
              </button>
            )}
            {done && (
              <>
                <button
                  type="button"
                  className="icon-btn"
                  title="打开文件"
                  aria-label="打开文件"
                  onClick={() => void run(api.openTaskFile(task.id))}
                >
                  <FileIcon size={15} />
                </button>
                <button
                  type="button"
                  className="icon-btn"
                  title="重新下载"
                  aria-label="重新下载"
                  onClick={() => void run(api.redownloadTask(task.id))}
                >
                  <RotateCcw size={15} />
                </button>
              </>
            )}
            <button
              type="button"
              className="icon-btn"
              title="打开所在目录"
              aria-label="打开所在目录"
              onClick={() => void run(api.revealTaskFile(task.id))}
            >
              <FolderOpen size={15} />
            </button>
            <button
              type="button"
              className="icon-btn"
              title="详情"
              aria-label="详情"
              onClick={() => setDetailTaskId(task.id)}
            >
              <Info size={15} />
            </button>
            {canRename && (
              <button
                type="button"
                className="icon-btn"
                title="重命名"
                aria-label="重命名"
                onClick={startRename}
              >
                <Pencil size={15} />
              </button>
            )}
            <button
              type="button"
              className="icon-btn"
              title="删除"
              aria-label="删除"
              onClick={() => void run(api.removeTask(task.id, false))}
            >
              <Trash2 size={15} />
            </button>
          </>
        )}
      </div>
    </div>
  );
});

interface ContextMenuState {
  taskId: number;
  x: number;
  y: number;
}

function TaskContextMenu({
  menu,
  onClose,
  onRequestRename,
}: {
  menu: ContextMenuState;
  onClose: () => void;
  onRequestRename: (taskId: number) => void;
}) {
  const task = useTasks((s) => s.tasks[menu.taskId]);
  const setDetailTaskId = useTasks((s) => s.setDetailTaskId);
  const menuRef = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number }>({
    left: Math.max(MENU_MARGIN, Math.min(menu.x, window.innerWidth - 208)),
    top: Math.max(MENU_MARGIN, Math.min(menu.y, window.innerHeight - 320)),
  });

  useLayoutEffect(() => {
    const el = menuRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const maxLeft = Math.max(MENU_MARGIN, window.innerWidth - rect.width - MENU_MARGIN);
    const maxTop = Math.max(MENU_MARGIN, window.innerHeight - rect.height - MENU_MARGIN);
    setPos({
      left: Math.min(Math.max(MENU_MARGIN, menu.x), maxLeft),
      top: Math.min(Math.max(MENU_MARGIN, menu.y), maxTop),
    });
  }, [menu.x, menu.y]);

  useEffect(() => {
    menuRef.current?.focus();
    const onPointerDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) onClose();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    const onResize = () => onClose();
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", onResize);
    };
  }, [onClose]);

  if (!task) return null;

  const downloading = task.status === "downloading";
  const seeding = task.status === "seeding";
  const done = task.status === "completed" || seeding;
  const isBt = task.kind === "bt";
  const canRename = !isBt && !downloading && task.status !== "queued" && !task.trashed;
  const run = (p: Promise<unknown>) => p.catch((e) => toast(errorText(e)));

  const handleMenuKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const el = menuRef.current;
    if (!el) return;
    const items = Array.from(el.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)'));
    if (items.length === 0) return;
    const idx = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "ArrowDown") {
      e.preventDefault();
      items[(idx + 1 + items.length) % items.length]?.focus();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      items[(idx - 1 + items.length) % items.length]?.focus();
    } else if (e.key === "Home") {
      e.preventDefault();
      items[0]?.focus();
    } else if (e.key === "End") {
      e.preventDefault();
      items[items.length - 1]?.focus();
    }
  };

  const itemClass =
    "flex w-full cursor-pointer items-center gap-2 rounded-md border-0 bg-transparent px-2.5 py-1.5 text-left text-sm transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-45 disabled:hover:bg-transparent";

  const invokeAndClose = (fn: () => void) => {
    onClose();
    fn();
  };

  return (
    <div
      ref={menuRef}
      role="menu"
      aria-label={`${task.fileName} 操作菜单`}
      tabIndex={-1}
      onKeyDown={handleMenuKeyDown}
      onContextMenu={(e) => e.preventDefault()}
      className="surface-elevated fixed z-50 w-48 p-1 outline-none"
      style={{ left: pos.left, top: pos.top }}
    >
      {task.trashed ? (
        <>
          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => void run(api.restoreTask(task.id)))}
          >
            <Undo2 size={15} aria-hidden />
            还原
          </button>
          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => setDetailTaskId(task.id))}
          >
            <Info size={15} aria-hidden />
            查看详情
          </button>
          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => void copyText(task.url, "已复制下载链接"))}
          >
            <Copy size={15} aria-hidden />
            复制链接
          </button>
          <div className="my-1" style={{ borderTop: "1px solid var(--line)" }} />
          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--danger)" }}
            onClick={() =>
              invokeAndClose(() => {
                const withFile = confirmRemoveTrashed(task);
                void run(api.removeTask(task.id, withFile));
              })
            }
          >
            <Trash2 size={15} aria-hidden />
            彻底删除
          </button>
        </>
      ) : (
        <>
          {downloading || task.status === "queued" ? (
            <button
              type="button"
              role="menuitem"
              className={itemClass}
              style={{ color: "var(--text)" }}
              onClick={() => invokeAndClose(() => void run(api.pauseTask(task.id)))}
            >
              <Pause size={15} aria-hidden />
              暂停
            </button>
          ) : seeding ? (
            <button
              type="button"
              role="menuitem"
              className={itemClass}
              style={{ color: "var(--text)" }}
              onClick={() => invokeAndClose(() => void run(api.pauseTask(task.id)))}
            >
              <Square size={14} aria-hidden />
              停止做种
            </button>
          ) : task.status === "paused" || task.status === "error" ? (
            <button
              type="button"
              role="menuitem"
              className={itemClass}
              style={{ color: "var(--text)" }}
              onClick={() => invokeAndClose(() => void run(api.resumeTask(task.id)))}
            >
              <Play size={15} aria-hidden />
              {task.status === "error" ? "重试" : "继续"}
            </button>
          ) : (
            <button
              type="button"
              role="menuitem"
              className={itemClass}
              style={{ color: "var(--text)" }}
              onClick={() => invokeAndClose(() => void run(api.redownloadTask(task.id)))}
            >
              <RotateCcw size={15} aria-hidden />
              重新下载
            </button>
          )}

          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => setDetailTaskId(task.id))}
          >
            <Info size={15} aria-hidden />
            查看详情
          </button>

          <button
            type="button"
            role="menuitem"
            disabled={!done}
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => void run(api.openTaskFile(task.id)))}
          >
            <FileIcon size={15} aria-hidden />
            打开文件
          </button>

          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => void run(api.revealTaskFile(task.id)))}
          >
            <FolderOpen size={15} aria-hidden />
            打开所在目录
          </button>

          <div className="my-1" style={{ borderTop: "1px solid var(--line)" }} />

          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => void copyText(task.url, "已复制下载链接"))}
          >
            <Copy size={15} aria-hidden />
            复制链接
          </button>

          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => setDetailTaskId(task.id))}
          >
            <ShieldCheck size={15} aria-hidden />
            校验哈希
          </button>

          <button
            type="button"
            role="menuitem"
            disabled={!canRename}
            className={itemClass}
            style={{ color: "var(--text)" }}
            onClick={() => invokeAndClose(() => onRequestRename(task.id))}
          >
            <Pencil size={15} aria-hidden />
            重命名
          </button>

          <div className="my-1" style={{ borderTop: "1px solid var(--line)" }} />

          <button
            type="button"
            role="menuitem"
            className={itemClass}
            style={{ color: "var(--danger)" }}
            onClick={() => invokeAndClose(() => void run(api.removeTask(task.id, false)))}
          >
            <Trash2 size={15} aria-hidden />
            删除
          </button>
        </>
      )}
    </div>
  );
}

export function TaskList() {
  const order = useTasks((s) => s.order);
  const tasks = useTasks((s) => s.tasks);
  const view = useTasks((s) => s.view);
  const category = useTasks((s) => s.category);
  const sortBy = useTasks((s) => s.sortBy);
  const search = useTasks((s) => s.search);
  const toggleSelect = useTasks((s) => s.toggleSelect);
  const selectRange = useTasks((s) => s.selectRange);
  const selectAll = useTasks((s) => s.selectAll);

  const parent = useRef<HTMLDivElement>(null);
  const [menu, setMenu] = useState<ContextMenuState | null>(null);
  const [renameTaskId, setRenameTaskId] = useState<number | null>(null);

  const rows = useMemo(() => {
    const filtered = order
      .map((id) => tasks[id])
      .filter((t): t is Task => !!t && matchesFilters(t, view, category, search));
    return sortTasks(filtered, sortBy);
  }, [order, tasks, view, category, sortBy, search]);

  const rowIds = useMemo(() => rows.map((t) => t.id), [rows]);
  const rowIdsRef = useRef<number[]>(rowIds);
  useEffect(() => {
    rowIdsRef.current = rowIds;
  }, [rowIds]);

  const handleSelectClick = useCallback(
    (
      id: number,
      e: Pick<ReactMouseEvent<HTMLElement>, "shiftKey" | "ctrlKey" | "metaKey">,
      isCheckbox: boolean,
    ) => {
      if (e.shiftKey) {
        selectRange(rowIdsRef.current, id);
        return;
      }
      if (isCheckbox || e.ctrlKey || e.metaKey) {
        toggleSelect(id, true);
        return;
      }
      toggleSelect(id, false);
    },
    [selectRange, toggleSelect],
  );

  const handleOpenContextMenu = useCallback(
    (taskId: number, x: number, y: number) => {
      const current = useTasks.getState().selectedIds;
      if (!current.includes(taskId)) {
        toggleSelect(taskId, false);
      }
      setMenu({ taskId, x, y });
    },
    [toggleSelect],
  );

  const handleCloseMenu = useCallback(() => setMenu(null), []);
  const handleClearRenameRequest = useCallback(() => setRenameTaskId(null), []);
  const handleRequestRename = useCallback((taskId: number) => setRenameTaskId(taskId), []);

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      if ((e.target as HTMLElement).closest("input,textarea,select")) return;
      e.preventDefault();
      selectAll(rowIdsRef.current);
    }
  };

  const virt = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => ROW_H,
    overscan: 8,
  });

  if (rows.length === 0) {
    const emptyText =
      search.trim() || category !== "all"
        ? "没有匹配的任务"
        : view === "trash"
          ? "回收站是空的"
          : view === "completed"
            ? "还没有完成的任务"
            : "点击「新建任务」开始下载";
    return (
      <div className="flex flex-1 items-center justify-center" style={{ color: "var(--muted)" }}>
        {emptyText}
      </div>
    );
  }

  return (
    <>
      <div
        ref={parent}
        role="table"
        aria-label="任务列表"
        tabIndex={0}
        onKeyDown={handleKeyDown}
        onScroll={() => {
          if (menu) setMenu(null);
        }}
        className="flex-1 overflow-auto outline-none"
        style={{ background: "var(--panel)" }}
      >
        <div role="rowgroup" style={{ height: virt.getTotalSize(), position: "relative" }}>
          {virt.getVirtualItems().map((v) => {
            const task = rows[v.index];
            return (
              <div
                key={task.id}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  right: 0,
                  transform: `translateY(${v.start}px)`,
                }}
              >
                <Row
                  task={task}
                  isRenameRequested={renameTaskId === task.id}
                  onClearRenameRequest={handleClearRenameRequest}
                  onSelectClick={handleSelectClick}
                  onOpenContextMenu={handleOpenContextMenu}
                />
              </div>
            );
          })}
        </div>
      </div>

      {menu && (
        <TaskContextMenu
          menu={menu}
          onClose={handleCloseMenu}
          onRequestRename={handleRequestRename}
        />
      )}
    </>
  );
}
