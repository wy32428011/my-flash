import { useEffect, useMemo, useState } from "react";
import { ArrowUpDown, CheckSquare, Pause, Play, Plus, Search, Trash2, X } from "lucide-react";
import { api, errorText, type Task } from "../../lib/api";
import { matchesFilters, sortTasks, useTasks, type SortBy } from "../../stores/tasks";
import { toast } from "../../components/toast";

const TITLES = {
  downloading: "正在下载",
  completed: "已完成",
  trash: "回收站",
  settings: "设置",
} as const;

const SORT_OPTIONS: { value: SortBy; label: string }[] = [
  { value: "createdDesc", label: "最新创建" },
  { value: "createdAsc", label: "最早创建" },
  { value: "nameAsc", label: "文件名" },
  { value: "sizeDesc", label: "文件大小" },
  { value: "status", label: "状态" },
];

function BatchActionBar() {
  const view = useTasks((s) => s.view);
  const category = useTasks((s) => s.category);
  const search = useTasks((s) => s.search);
  const sortBy = useTasks((s) => s.sortBy);
  const order = useTasks((s) => s.order);
  const tasks = useTasks((s) => s.tasks);
  const selectedIds = useTasks((s) => s.selectedIds);
  const selectAll = useTasks((s) => s.selectAll);
  const clearSelection = useTasks((s) => s.clearSelection);

  const [busy, setBusy] = useState(false);
  const [confirmTrash, setConfirmTrash] = useState(false);
  const [deleteFiles, setDeleteFiles] = useState(false);

  const visibleIds = useMemo(() => {
    const filtered = order
      .map((id) => tasks[id])
      .filter((t): t is Task => !!t && matchesFilters(t, view, category, search));
    return sortTasks(filtered, sortBy).map((t) => t.id);
  }, [order, tasks, view, category, search, sortBy]);

  const hasDoneSelected = useMemo(
    () =>
      selectedIds.some((id) => {
        const t = tasks[id];
        return t ? t.status === "completed" || t.status === "seeding" : false;
      }),
    [selectedIds, tasks],
  );

  useEffect(() => {
    setConfirmTrash(false);
  }, [view, selectedIds]);

  const runBatch = async (fn: () => Promise<void>, clearAfter = false) => {
    setBusy(true);
    try {
      await fn();
      if (clearAfter) clearSelection();
      setConfirmTrash(false);
    } catch (e) {
      toast(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteClick = () => {
    if (view === "trash") {
      setDeleteFiles(!hasDoneSelected);
      setConfirmTrash(true);
      return;
    }
    void runBatch(() => api.removeTasks(selectedIds, false), true);
  };

  const btnStyle = {
    border: "1px solid var(--line)",
    background: "var(--panel)",
    color: "var(--text)",
  } as const;

  return (
    <div
      role="region"
      aria-label="批量操作"
      className="flex flex-wrap items-center gap-2 px-4 py-2 text-xs"
      style={{
        background: "var(--brand-soft)",
        borderTop: "1px solid var(--line)",
      }}
    >
      <span className="font-semibold tabular-nums" style={{ color: "var(--brand)" }}>
        已选 {selectedIds.length} 项
      </span>

      <button
        type="button"
        disabled={busy || visibleIds.length === 0}
        onClick={() => selectAll(visibleIds)}
        className="inline-flex cursor-pointer items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
        style={btnStyle}
      >
        <CheckSquare size={13} aria-hidden />
        全选当前列表
      </button>

      {view !== "trash" && (
        <>
          <button
            type="button"
            disabled={busy}
            onClick={() => void runBatch(() => api.resumeTasks(selectedIds))}
            className="inline-flex cursor-pointer items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
            style={btnStyle}
          >
            <Play size={13} aria-hidden />
            批量继续
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => void runBatch(() => api.pauseTasks(selectedIds))}
            className="inline-flex cursor-pointer items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
            style={btnStyle}
          >
            <Pause size={13} aria-hidden />
            批量暂停
          </button>
        </>
      )}

      {confirmTrash ? (
        <div
          className="inline-flex flex-wrap items-center gap-2 rounded-md px-2.5 py-1"
          style={{
            background: "var(--panel)",
            border: "1px solid var(--danger)",
          }}
        >
          <label className="inline-flex cursor-pointer items-center gap-1.5" style={{ color: "var(--text)" }}>
            <input
              type="checkbox"
              checked={deleteFiles}
              onChange={(e) => setDeleteFiles(e.target.checked)}
              className="cursor-pointer accent-[var(--danger)]"
            />
            同时删除磁盘文件
          </label>
          <button
            type="button"
            disabled={busy}
            onClick={() => void runBatch(() => api.removeTasks(selectedIds, deleteFiles), true)}
            className="cursor-pointer rounded border-0 px-2 py-0.5 font-medium text-white disabled:cursor-default disabled:opacity-50"
            style={{ background: "var(--danger)" }}
          >
            确认彻底删除
          </button>
          <button
            type="button"
            disabled={busy}
            onClick={() => setConfirmTrash(false)}
            className="cursor-pointer rounded px-2 py-0.5 hover:bg-[var(--panel-hover)]"
            style={{ border: "1px solid var(--line)", background: "transparent", color: "var(--muted)" }}
          >
            取消
          </button>
        </div>
      ) : (
        <button
          type="button"
          disabled={busy}
          onClick={handleDeleteClick}
          className="inline-flex cursor-pointer items-center gap-1 rounded-md px-2.5 py-1 font-medium transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
          style={{
            border: "1px solid var(--line)",
            background: "var(--panel)",
            color: "var(--danger)",
          }}
        >
          <Trash2 size={13} aria-hidden />
          {view === "trash" ? "批量彻底删除" : "批量删除"}
        </button>
      )}

      <button
        type="button"
        disabled={busy}
        onClick={clearSelection}
        className="ml-auto inline-flex cursor-pointer items-center gap-1 rounded-md border-0 bg-transparent px-2 py-1 font-medium transition-colors hover:bg-[var(--panel)]"
        style={{ color: "var(--muted)" }}
      >
        <X size={13} aria-hidden />
        取消选择
      </button>
    </div>
  );
}

export function TopBar() {
  const view = useTasks((s) => s.view);
  const search = useTasks((s) => s.search);
  const sortBy = useTasks((s) => s.sortBy);
  const selectedCount = useTasks((s) => s.selectedIds.length);
  const setSearch = useTasks((s) => s.setSearch);
  const setSortBy = useTasks((s) => s.setSortBy);
  const openNewTask = useTasks((s) => s.openNewTask);

  const run = (p: Promise<unknown>) => p.catch((e) => toast(errorText(e)));

  return (
    <header
      className="flex shrink-0 flex-col"
      style={{ background: "var(--panel)", borderBottom: "1px solid var(--line)" }}
    >
      <div className="flex flex-wrap items-center gap-2.5 px-4 py-3">
        <h1 className="m-0 mr-1 text-base font-semibold" style={{ color: "var(--text)" }}>
          {TITLES[view]}
        </h1>

        <button
          type="button"
          onClick={() => openNewTask()}
          title="新建任务 (Ctrl+N)"
          className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border-0 bg-[var(--brand)] px-3 py-1.5 text-sm font-medium text-white transition-colors hover:bg-[var(--brand-hover)]"
        >
          <Plus size={16} aria-hidden />
          <span>新建任务</span>
          <kbd
            aria-hidden
            className="ml-0.5 rounded px-1 py-0.5 font-sans text-[11px] leading-none font-normal"
            style={{ background: "rgba(255, 255, 255, 0.2)" }}
          >
            Ctrl+N
          </kbd>
        </button>

        {view === "downloading" && (
          <div className="flex items-center gap-0.5">
            <button
              type="button"
              aria-label="全部开始"
              title="全部开始"
              onClick={() => void run(api.resumeAll())}
              className="icon-btn"
            >
              <Play size={16} />
            </button>
            <button
              type="button"
              aria-label="全部暂停"
              title="全部暂停"
              onClick={() => void run(api.pauseAll())}
              className="icon-btn"
            >
              <Pause size={16} />
            </button>
          </div>
        )}

        <div className="ml-auto flex items-center gap-2">
          <label className="relative flex items-center">
            <span className="sr-only">排序方式</span>
            <ArrowUpDown
              size={14}
              aria-hidden
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
              style={{ color: "var(--muted)" }}
            />
            <select
              aria-label="排序方式"
              value={sortBy}
              onChange={(e) => setSortBy(e.target.value as SortBy)}
              className="cursor-pointer rounded-lg py-1.5 pl-8 pr-2.5 text-sm"
              style={{
                background: "var(--bg)",
                border: "1px solid var(--line)",
                color: "var(--text)",
              }}
            >
              {SORT_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </label>

          <label className="relative flex items-center">
            <span className="sr-only">搜索任务</span>
            <Search
              size={15}
              aria-hidden
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2"
              style={{ color: "var(--muted)" }}
            />
            <input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="搜索文件名或链接"
              className="w-56 rounded-lg py-1.5 pl-8 pr-7 text-sm"
              style={{
                background: "var(--bg)",
                border: "1px solid var(--line)",
                color: "var(--text)",
              }}
            />
            {search.length > 0 && (
              <button
                type="button"
                aria-label="清空搜索"
                onClick={() => setSearch("")}
                className="absolute right-1.5 top-1/2 inline-flex h-5 w-5 -translate-y-1/2 cursor-pointer items-center justify-center rounded border-0 bg-transparent hover:bg-[var(--panel-hover)]"
                style={{ color: "var(--muted)" }}
              >
                <X size={13} aria-hidden />
              </button>
            )}
          </label>
        </div>
      </div>

      {selectedCount > 0 && view !== "settings" && <BatchActionBar />}
    </header>
  );
}
