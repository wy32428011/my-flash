import { useCallback, useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { FileUp, FolderOpen, X } from "lucide-react";
import { api, errorText, type Task, type TorrentInfo } from "../../lib/api";
import { baseName, magnetHash, parseLinks, resolveMagnet } from "../../lib/format";
import { useTasks } from "../../stores/tasks";
import { toast } from "../../components/toast";
import { TorrentCard, type BtItem } from "./torrent-card";

const fieldStyle = { background: "var(--bg)", border: "1px solid var(--line)", color: "var(--text)" } as const;

const fileKey = (path: string) => `f:${path.replace(/\\/g, "/").toLowerCase()}`;
const magnetKey = (hash: string) => `m:${hash}`;

function safeIndices(info: TorrentInfo): Set<number> {
  return new Set(info.files.filter((f) => f.safe).map((f) => f.index));
}

export function NewTaskDialog() {
  const isOpen = useTasks((s) => s.newTaskOpen);
  const prefillUrls = useTasks((s) => s.prefillUrls);
  const prefillTorrents = useTasks((s) => s.prefillTorrents);
  const close = useTasks((s) => s.closeNewTask);
  const downloadDir = useTasks((s) => s.settings?.downloadDir);
  const defaultConns = useTasks((s) => s.settings?.connections);

  const [text, setText] = useState("");
  const textRef = useRef("");
  const [dir, setDir] = useState("");
  const [conns, setConns] = useState(8);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [items, setItems] = useState<BtItem[]>([]);
  const area = useRef<HTMLTextAreaElement>(null);
  // 与 state 同步的副本,供异步回调读取最新列表
  const itemsRef = useRef<BtItem[]>([]);
  // 每次打开/关闭递增,丢弃上一次弹窗遗留的异步解析结果
  const gen = useRef(0);
  // 每个 item key 的单调请求 ID,防止移除后重新添加同 key 时被旧请求覆盖
  const reqSeq = useRef(0);
  const activeReqs = useRef(new Map<string, number>());

  const updateText = useCallback((fn: string | ((prev: string) => string)) => {
    setText((prev) => {
      const next = typeof fn === "function" ? fn(prev) : fn;
      textRef.current = next;
      return next;
    });
  }, []);

  const update = useCallback((fn: (prev: BtItem[]) => BtItem[]) => {
    itemsRef.current = fn(itemsRef.current);
    setItems(itemsRef.current);
  }, []);
  const patch = useCallback(
    (key: string, p: Partial<BtItem>) => update((prev) => prev.map((it) => (it.key === key ? { ...it, ...p } : it))),
    [update],
  );

  const inspect = useCallback(
    async (key: string) => {
      const item = itemsRef.current.find((it) => it.key === key);
      if (!item || item.status === "loading") return;
      const g = gen.current;
      const reqId = ++reqSeq.current;
      activeReqs.current.set(key, reqId);
      patch(key, { status: "loading", error: null });
      try {
        const info = await api.inspectTorrent(item.source);
        if (g !== gen.current || activeReqs.current.get(key) !== reqId || !itemsRef.current.some((it) => it.key === key)) return;
        const dup = itemsRef.current.find((it) => it.key !== key && it.info?.infoHash === info.infoHash);
        if (dup) {
          patch(key, { status: "error", error: `与「${dup.label}」是同一个种子` });
        } else if (info.files.some((f) => !f.safe)) {
          // 后端(librqbit)会为种子内每个文件建盘,含不安全路径的种子整体拒绝
          const n = info.files.filter((f) => !f.safe).length;
          patch(key, { status: "error", label: info.name, error: `种子包含 ${n} 个不安全的文件路径,无法添加` });
        } else {
          patch(key, { status: "ready", info, label: info.name, selected: safeIndices(info), error: null });
        }
      } catch (e) {
        if (g === gen.current && activeReqs.current.get(key) === reqId) patch(key, { status: "error", error: errorText(e) });
      }
    },
    [patch],
  );

  /** 追加种子文件;本地文件解析很快,添加后立即解析。 */
  const addFiles = useCallback(
    (paths: string[]) => {
      const existing = new Set(itemsRef.current.map((it) => it.key));
      const fresh: BtItem[] = [];
      for (const path of paths) {
        const key = fileKey(path);
        if (existing.has(key)) continue;
        existing.add(key);
        fresh.push({ key, source: { type: "file", path }, label: baseName(path), status: "pending", info: null, selected: new Set(), error: null });
      }
      if (fresh.length === 0) return;
      update((prev) => [...prev, ...fresh]);
      fresh.forEach((it) => void inspect(it.key));
    },
    [update, inspect],
  );

  // 打开时重置
  useEffect(() => {
    gen.current++;
    activeReqs.current.clear();
    if (!isOpen) return;
    update(() => []);
    updateText("");
    setError("");
    setBusy(false);
    setTimeout(() => area.current?.focus(), 0);
  }, [isOpen, update, updateText]);

  // 剪贴板 / 单实例事件预填的链接(弹窗已打开时追加,不覆盖已填内容)
  useEffect(() => {
    if (!isOpen || prefillUrls.length === 0) return;
    const incoming = useTasks.getState().takePrefillUrls();
    if (incoming.length === 0) return;
    updateText((prev) => {
      const lines = prev
        .split(/\r?\n/)
        .map((l) => l.trim())
        .filter(Boolean);
      const seen = new Set(lines);
      for (const u of incoming) {
        if (!seen.has(u)) {
          seen.add(u);
          lines.push(u);
        }
      }
      return lines.join("\n");
    });
  }, [isOpen, prefillUrls, updateText]);

  useEffect(() => {
    if (!isOpen) return;
    setDir(downloadDir ?? "");
    setConns(defaultConns ?? 8);
  }, [isOpen, downloadDir, defaultConns]);

  // 拖拽 / torrent-file 事件预填的种子(弹窗已打开时追加)
  useEffect(() => {
    if (!isOpen || prefillTorrents.length === 0) return;
    addFiles(useTasks.getState().takePrefillTorrents());
  }, [isOpen, prefillTorrents, addFiles]);

  useEffect(() => {
    if (!isOpen) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && !busy && close();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isOpen, busy, close]);

  const onToggle = useCallback(
    (key: string, index: number, checked: boolean) =>
      update((prev) =>
        prev.map((it) => {
          if (it.key !== key) return it;
          const selected = new Set(it.selected);
          if (checked) selected.add(index);
          else selected.delete(index);
          return { ...it, selected, error: null };
        }),
      ),
    [update],
  );
  const onAll = useCallback(
    (key: string, all: boolean) =>
      update((prev) => prev.map((it) => (it.key === key && it.info ? { ...it, selected: all ? safeIndices(it.info) : new Set<number>(), error: null } : it))),
    [update],
  );
  const onRemove = useCallback(
    (key: string) => {
      activeReqs.current.delete(key);
      update((prev) => prev.filter((it) => it.key !== key));
    },
    [update],
  );
  const onRetry = useCallback((key: string) => void inspect(key), [inspect]);

  if (!isOpen) return null;

  const links = parseLinks(text);
  const loading = items.some((it) => it.status === "loading");
  const needResolve = links.bt.length > 0 || items.some((it) => it.status === "pending");
  const ready = items.filter((it) => it.status === "ready");
  const submitCount = links.http.length + ready.length;

  const pickDir = async () => {
    try {
      const d = await open({ directory: true, defaultPath: dir || undefined });
      if (typeof d === "string") setDir(d);
    } catch (e) {
      toast(errorText(e));
    }
  };

  const pickTorrents = async () => {
    try {
      const picked = await open({ multiple: true, directory: false, filters: [{ name: "种子", extensions: ["torrent"] }] });
      if (picked) addFiles(Array.isArray(picked) ? picked : [picked]);
    } catch (e) {
      toast(errorText(e));
    }
  };

  /** 把文本框里的磁力链接移到 BT 列表,并解析所有待解析的来源。 */
  const resolveAll = () => {
    setError("");
    const existing = new Set(itemsRef.current.map((it) => it.key));
    const fresh: BtItem[] = [];
    for (const uri of links.bt) {
      const hash = magnetHash(uri);
      if (!hash) continue;
      const key = magnetKey(hash);
      if (existing.has(key)) continue;
      existing.add(key);
      fresh.push({ key, source: { type: "magnet", uri }, label: uri, status: "pending", info: null, selected: new Set(), error: null });
    }
    if (links.bt.length > 0) {
      updateText(
        text
          .split(/\s+/)
          .filter((t) => t && !resolveMagnet(t))
          .join("\n"),
      );
    }
    update((prev) => [...prev, ...fresh]);
    itemsRef.current.filter((it) => it.status === "pending").forEach((it) => void inspect(it.key));
  };

  const submit = async () => {
    if (submitCount === 0) {
      setError("请输入下载链接,或添加种子文件 / 磁力链接");
      return;
    }
    const empty = ready.filter((it) => it.selected.size === 0);
    if (empty.length > 0) {
      empty.forEach((it) => patch(it.key, { error: "请至少选择一个文件" }));
      setError("有种子未选择任何文件");
      return;
    }
    setBusy(true);
    setError("");
    const target = dir || undefined;
    let added = 0;
    let failed = 0;
    // 任务状态以后端事件为准;只补上列表里还没有的任务,避免把「下载中」覆盖回「排队中」
    const adopt = (t: Task) => {
      if (!useTasks.getState().tasks[t.id]) useTasks.getState().upsert(t);
    };

    const httpJob = (async () => {
      if (links.http.length === 0) return;
      try {
        const results = await api.addTasks(links.http.map((url) => ({ url, dir: target, connections: conns })));
        const bad = results.filter((r) => r.error);
        const succeeded = new Set(results.filter((r) => !r.error).map((r) => r.url));
        results.forEach((r) => r.task && adopt(r.task));
        added += results.length - bad.length;
        failed += bad.length;
        // 仅移除本次成功的链接,保留失败项以及提交期间新到达的链接
        updateText((prev) =>
          prev
            .split(/\r?\n/)
            .map((l) => l.trim())
            .filter((l) => l && !succeeded.has(l))
            .join("\n"),
        );
        if (bad.length > 0) setError(bad.map((f) => `${f.url}\n  → ${f.error}`).join("\n"));
      } catch (e) {
        failed += links.http.length;
        setError(errorText(e));
      }
    })();

    const btJobs = ready.map(async (it) => {
      if (!it.info) return;
      const safe = it.info.files.filter((f) => f.safe).length;
      // 选中全部安全文件时传空数组,由后端展开,避免巨型种子传递大数组
      const files = it.selected.size === safe ? [] : [...it.selected].sort((a, b) => a - b);
      try {
        const task = await api.addTorrent({ infoHash: it.info.infoHash, dir: target, files });
        adopt(task);
        added++;
        onRemove(it.key);
      } catch (e) {
        failed++;
        patch(it.key, { error: errorText(e) });
      }
    });

    await Promise.all([httpJob, ...btJobs]);
    setBusy(false);
    const remainingLinks = parseLinks(textRef.current);
    if (failed === 0 && itemsRef.current.length === 0 && remainingLinks.http.length === 0 && remainingLinks.bt.length === 0) {
      close();
      useTasks.getState().setView("downloading");
    } else if (added > 0) {
      toast(`已添加 ${added} 个任务`);
    }
  };

  const primaryLabel = busy ? "添加中…" : needResolve ? "解析种子" : `开始下载${submitCount > 1 ? `(${submitCount})` : ""}`;
  // 有新的待解析来源时允许继续解析;开始下载需等全部解析结束
  const primaryDisabled = busy || (!needResolve && (loading || submitCount === 0));

  return (
    <div className="fixed inset-0 z-40 flex items-center justify-center" style={{ background: "rgba(0,0,0,.45)" }} onMouseDown={(e) => e.target === e.currentTarget && !busy && close()}>
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="nt-title"
        className="flex max-h-[90vh] max-w-[92vw] flex-col rounded-xl p-5 shadow-2xl"
        style={{ width: items.length > 0 ? 680 : 560, background: "var(--panel)", border: "1px solid var(--line)" }}
      >
        <div className="mb-3 flex items-center">
          <h2 id="nt-title" className="m-0 text-base font-semibold">
            新建下载任务
          </h2>
          <button className="icon-btn ml-auto" aria-label="关闭" onClick={close} disabled={busy}>
            <X size={16} />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-auto pr-0.5">
          <label className="mb-1 block text-xs" style={{ color: "var(--muted)" }} htmlFor="nt-urls">
            下载链接(每行一个,支持 http/https、磁力链接 magnet、迅雷 thunder 链接)
          </label>
          <textarea
            id="nt-urls"
            ref={area}
            value={text}
            onChange={(e) => updateText(e.target.value)}
            disabled={busy}
            rows={items.length > 0 ? 3 : 6}
            placeholder={"https://example.com/file.zip\nmagnet:?xt=urn:btih:..."}
            className="w-full resize-none rounded-lg p-2 font-mono text-xs"
            style={fieldStyle}
          />
          <div className="mt-1 flex items-center gap-2 text-xs" style={{ color: "var(--muted)" }}>
            <span>
              识别到 {links.http.length} 个下载链接{links.bt.length > 0 ? `、${links.bt.length} 个磁力链接` : ""}
            </span>
            <button className="ml-auto flex cursor-pointer items-center gap-1 rounded-lg px-2 py-1" style={fieldStyle} onClick={pickTorrents} disabled={busy}>
              <FileUp size={14} aria-hidden /> 打开种子文件
            </button>
          </div>

          {items.length > 0 && (
            <section aria-label="BT 种子" className="mt-3">
              <div className="mb-1 text-xs" style={{ color: "var(--muted)" }}>
                BT 种子({items.length})
              </div>
              <ul className="m-0 flex list-none flex-col gap-2 p-0">
                {items.map((it) => (
                  <TorrentCard key={it.key} item={it} busy={busy} onToggle={onToggle} onAll={onAll} onRemove={onRemove} onRetry={onRetry} />
                ))}
              </ul>
            </section>
          )}

          <label className="mb-1 mt-3 block text-xs" style={{ color: "var(--muted)" }} htmlFor="nt-dir">
            保存到
          </label>
          <div className="flex gap-2">
            <input id="nt-dir" value={dir} onChange={(e) => setDir(e.target.value)} disabled={busy} className="min-w-0 flex-1 rounded-lg px-2 py-1.5" style={fieldStyle} />
            <button className="flex cursor-pointer items-center gap-1 rounded-lg px-3" style={fieldStyle} onClick={pickDir} disabled={busy}>
              <FolderOpen size={15} aria-hidden /> 浏览
            </button>
          </div>

          <label className="mb-1 mt-3 block text-xs" style={{ color: "var(--muted)" }} htmlFor="nt-conns">
            连接数:{conns}(仅 HTTP 任务)
          </label>
          <input id="nt-conns" type="range" min={1} max={32} value={conns} onChange={(e) => setConns(Number(e.target.value))} disabled={busy} className="w-full" />

          {error && (
            <pre role="alert" className="mt-3 max-h-28 overflow-auto whitespace-pre-wrap rounded-lg p-2 text-xs" style={{ background: "var(--bg)", color: "var(--danger)" }}>
              {error}
            </pre>
          )}
        </div>

        <div className="mt-4 flex justify-end gap-2">
          <button className="cursor-pointer rounded-lg px-4 py-1.5" style={fieldStyle} onClick={close} disabled={busy}>
            取消
          </button>
          <button
            className="cursor-pointer rounded-lg border-0 px-4 py-1.5 font-medium text-white disabled:opacity-50"
            style={{ background: "var(--brand)" }}
            onClick={needResolve ? resolveAll : submit}
            disabled={primaryDisabled}
          >
            {loading && !busy && !needResolve ? "解析中…" : primaryLabel}
          </button>
        </div>
      </div>
    </div>
  );
}
