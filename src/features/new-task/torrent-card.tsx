import { memo, useMemo, useRef } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { AlertCircle, FileBox, Loader2, Magnet, RotateCcw, X } from "lucide-react";
import type { TorrentFile, TorrentInfo, TorrentSource } from "../../lib/api";
import { formatBytes } from "../../lib/format";

export type BtStatus = "pending" | "loading" | "ready" | "error";

/** 新建任务弹窗里的一个 BT 来源(磁力链接或种子文件)。 */
export interface BtItem {
  key: string;
  source: TorrentSource;
  /** 解析前显示的名字(磁力链接 / 文件名),解析后为种子名 */
  label: string;
  status: BtStatus;
  info: TorrentInfo | null;
  selected: ReadonlySet<number>;
  /** 解析失败或添加失败的原因 */
  error: string | null;
}

const FILE_ROW_H = 28;
const VISIBLE_ROWS = 8;

const btnStyle = { background: "var(--bg)", border: "1px solid var(--line)", color: "var(--text)" } as const;

/** 文件列表始终虚拟化,上万个文件的种子也不会卡住界面。 */
const FileList = memo(function FileList({
  itemKey,
  name,
  files,
  selected,
  disabled,
  onToggle,
}: {
  itemKey: string;
  name: string;
  files: TorrentFile[];
  selected: ReadonlySet<number>;
  disabled: boolean;
  onToggle: (key: string, index: number, checked: boolean) => void;
}) {
  const parent = useRef<HTMLDivElement>(null);
  const virt = useVirtualizer({
    count: files.length,
    getScrollElement: () => parent.current,
    estimateSize: () => FILE_ROW_H,
    overscan: 10,
  });
  const height = Math.min(files.length, VISIBLE_ROWS) * FILE_ROW_H;

  return (
    <div
      ref={parent}
      role="group"
      aria-label={`${name} 的文件列表`}
      className="overflow-auto rounded-lg"
      style={{ height, background: "var(--bg)", border: "1px solid var(--line)" }}
    >
      <div style={{ height: virt.getTotalSize(), position: "relative" }}>
        {virt.getVirtualItems().map((v) => {
          const f = files[v.index];
          return (
            <label
              key={f.index}
              className="absolute left-0 right-0 flex items-center gap-2 px-2 text-xs"
              style={{ top: 0, height: FILE_ROW_H, transform: `translateY(${v.start}px)`, cursor: f.safe ? "pointer" : "not-allowed", opacity: f.safe ? 1 : 0.6 }}
              title={f.path}
            >
              <input
                type="checkbox"
                checked={f.safe && selected.has(f.index)}
                disabled={!f.safe || disabled}
                onChange={(e) => onToggle(itemKey, f.index, e.target.checked)}
              />
              <span className="min-w-0 flex-1 truncate font-mono">{f.path}</span>
              {!f.safe && (
                <span className="shrink-0" style={{ color: "var(--danger)" }}>
                  不安全路径,已禁用
                </span>
              )}
              <span className="shrink-0" style={{ color: "var(--muted)" }}>
                {formatBytes(f.size)}
              </span>
            </label>
          );
        })}
      </div>
    </div>
  );
});

export const TorrentCard = memo(function TorrentCard({
  item,
  busy,
  onToggle,
  onAll,
  onRemove,
  onRetry,
}: {
  item: BtItem;
  busy: boolean;
  onToggle: (key: string, index: number, checked: boolean) => void;
  onAll: (key: string, all: boolean) => void;
  onRemove: (key: string) => void;
  onRetry: (key: string) => void;
}) {
  const { info, selected, status } = item;
  const Icon = item.source.type === "magnet" ? Magnet : FileBox;

  const { selectedSize, safeCount } = useMemo(() => {
    let size = 0;
    let safe = 0;
    for (const f of info?.files ?? []) {
      if (!f.safe) continue;
      safe++;
      if (selected.has(f.index)) size += f.size;
    }
    return { selectedSize: size, safeCount: safe };
  }, [info, selected]);

  return (
    <li className="rounded-lg p-2.5" style={{ border: "1px solid var(--line)" }}>
      <div className="flex items-center gap-2">
        <Icon size={18} aria-hidden style={{ color: "var(--brand)", flexShrink: 0 }} />
        <span className="min-w-0 flex-1 truncate font-medium" title={item.label}>
          {item.label}
        </span>
        {info && (
          <span className="shrink-0 text-xs" style={{ color: "var(--muted)" }}>
            {formatBytes(info.totalSize)}
          </span>
        )}
        <button className="icon-btn" style={{ width: 24, height: 24 }} aria-label={`移除 ${item.label}`} title="移除" onClick={() => onRemove(item.key)} disabled={busy}>
          <X size={14} />
        </button>
      </div>

      {status === "pending" && (
        <div className="mt-1 text-xs" style={{ color: "var(--muted)" }}>
          待解析
        </div>
      )}
      {status === "loading" && (
        <div className="mt-1 flex items-center gap-1 text-xs" style={{ color: "var(--muted)" }} role="status">
          <Loader2 size={13} className="animate-spin" aria-hidden />
          {item.source.type === "magnet" ? "正在获取种子信息(最长约 90 秒)…" : "解析中…"}
        </div>
      )}
      {status === "error" && (
        <div className="mt-1 flex items-start gap-1 text-xs" style={{ color: "var(--danger)" }} role="alert">
          <AlertCircle size={13} className="mt-0.5 shrink-0" aria-hidden />
          <span className="min-w-0 flex-1 break-all">{item.error ?? "解析失败"}</span>
          <button className="flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5" style={btnStyle} onClick={() => onRetry(item.key)} disabled={busy}>
            <RotateCcw size={12} aria-hidden /> 重试
          </button>
        </div>
      )}

      {status === "ready" && info && (
        <div className="mt-2">
          <div className="mb-1.5 flex items-center gap-2 text-xs" style={{ color: "var(--muted)" }}>
            <button className="cursor-pointer rounded px-2 py-0.5" style={btnStyle} onClick={() => onAll(item.key, true)} disabled={busy}>
              全选
            </button>
            <button className="cursor-pointer rounded px-2 py-0.5" style={btnStyle} onClick={() => onAll(item.key, false)} disabled={busy}>
              全不选
            </button>
            <span className="ml-auto" aria-live="polite">
              已选 {selected.size}/{safeCount} 个文件 · {formatBytes(selectedSize)}
              {safeCount < info.files.length ? ` · ${info.files.length - safeCount} 个不安全文件已禁用` : ""}
            </span>
          </div>
          <FileList itemKey={item.key} name={info.name} files={info.files} selected={selected} disabled={busy} onToggle={onToggle} />
          {item.error && (
            <div className="mt-1 flex items-start gap-1 text-xs" style={{ color: "var(--danger)" }} role="alert">
              <AlertCircle size={13} className="mt-0.5 shrink-0" aria-hidden />
              <span className="min-w-0 flex-1 break-all">{item.error}</span>
              {item.error !== "请至少选择一个文件" && (
                <button className="flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5" style={btnStyle} onClick={() => onRetry(item.key)} disabled={busy}>
                  <RotateCcw size={12} aria-hidden /> 重新解析
                </button>
              )}
            </div>
          )}
        </div>
      )}
    </li>
  );
});
