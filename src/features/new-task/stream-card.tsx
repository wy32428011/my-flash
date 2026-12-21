import { memo, useId } from "react";
import { AlertCircle, Loader2, Lock, Radio, RotateCcw, X } from "lucide-react";
import type { StreamInfo } from "../../lib/api";

export type StreamStatus = "pending" | "loading" | "ready" | "error";

/** 新建任务弹窗里的一个流媒体(HLS / DASH)来源。 */
export interface StreamItem {
  key: string;
  url: string;
  /** 解析前显示的名称(通常为 URL),解析后为标题 */
  label: string;
  status: StreamStatus;
  info: StreamInfo | null;
  selectedVariantId: string;
  fileName: string;
  /** 解析失败或添加失败的原因 */
  error: string | null;
}

const btnStyle = {
  background: "var(--bg)",
  border: "1px solid var(--line)",
  color: "var(--text)",
} as const;

const fieldStyle = {
  background: "var(--bg)",
  border: "1px solid var(--line)",
  color: "var(--text)",
} as const;

function formatBandwidth(bps: number | null): string | null {
  if (bps === null || !Number.isFinite(bps) || bps <= 0) return null;
  if (bps >= 1_000_000) {
    const mbps = bps / 1_000_000;
    return `${mbps.toFixed(mbps >= 10 ? 1 : 2)} Mbps`;
  }
  if (bps >= 1_000) {
    return `${Math.round(bps / 1_000)} Kbps`;
  }
  return `${Math.round(bps)} bps`;
}

export const StreamCard = memo(function StreamCard({
  item,
  busy,
  onSelectVariant,
  onFileNameChange,
  onRemove,
  onRetry,
}: {
  item: StreamItem;
  busy: boolean;
  onSelectVariant: (key: string, variantId: string) => void;
  onFileNameChange: (key: string, fileName: string) => void;
  onRemove: (key: string) => void;
  onRetry: (key: string) => void;
}) {
  const uid = useId();
  const { info, status } = item;
  const selectedVariant = info?.variants.find((v) => v.id === item.selectedVariantId) ?? null;
  const hasEncrypted = selectedVariant?.encrypted ?? info?.variants.some((v) => v.encrypted) ?? false;
  const protocolLabel = info?.streamType === "dash" ? "DASH" : info?.streamType === "hls" ? "HLS" : "流媒体";
  const displayTitle = info?.title || item.label;

  return (
    <li className="rounded-lg p-2.5" style={{ border: "1px solid var(--line)" }}>
      <div className="flex items-center gap-2">
        <Radio size={17} aria-hidden style={{ color: "var(--badge-hls)", flexShrink: 0 }} />
        <span
          className="shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium"
          style={{ background: "var(--badge-hls-soft)", color: "var(--badge-hls)" }}
        >
          {protocolLabel}
        </span>
        <span className="min-w-0 flex-1 truncate font-medium" title={displayTitle}>
          {displayTitle}
        </span>
        {info && hasEncrypted && (
          <span
            className="inline-flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-medium"
            style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
            title="检测到 AES-128 加密分片，下载时将自动尝试解密"
          >
            <Lock size={11} aria-hidden /> AES-128
          </span>
        )}
        <button
          type="button"
          className="icon-btn"
          style={{ width: 24, height: 24 }}
          aria-label={`移除 ${displayTitle}`}
          title="移除"
          onClick={() => onRemove(item.key)}
          disabled={busy}
        >
          <X size={14} />
        </button>
      </div>

      {status === "pending" && (
        <div className="mt-1.5 flex items-center gap-2 text-xs" style={{ color: "var(--muted)" }}>
          <span>待解析</span>
          <button
            type="button"
            className="ml-auto flex shrink-0 cursor-pointer items-center gap-1 rounded px-2 py-0.5"
            style={btnStyle}
            onClick={() => onRetry(item.key)}
            disabled={busy}
          >
            立即解析
          </button>
        </div>
      )}

      {status === "loading" && (
        <div className="mt-1.5 flex items-center gap-1 text-xs" style={{ color: "var(--muted)" }} role="status">
          <Loader2 size={13} className="animate-spin" aria-hidden />
          正在解析流媒体清单…
        </div>
      )}

      {status === "error" && (
        <div className="mt-1.5 flex items-start gap-1.5 text-xs" style={{ color: "var(--danger)" }} role="alert">
          <AlertCircle size={13} className="mt-0.5 shrink-0" aria-hidden />
          <span className="min-w-0 flex-1 break-all">{item.error ?? "解析失败"}</span>
          <button
            type="button"
            className="flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5"
            style={btnStyle}
            onClick={() => onRetry(item.key)}
            disabled={busy}
          >
            <RotateCcw size={12} aria-hidden /> 重试
          </button>
        </div>
      )}

      {status === "ready" && info && (
        <div className="mt-2.5 flex flex-col gap-2">
          <div>
            <label
              htmlFor={`${uid}-filename`}
              className="mb-1 block text-xs"
              style={{ color: "var(--muted)" }}
            >
              输出文件名
            </label>
            <input
              id={`${uid}-filename`}
              type="text"
              value={item.fileName}
              onChange={(e) => onFileNameChange(item.key, e.target.value)}
              disabled={busy}
              placeholder="留空则使用默认文件名"
              className="w-full rounded-lg px-2 py-1 text-xs"
              style={fieldStyle}
            />
          </div>

          {info.variants.length === 0 ? (
            <div className="flex items-center gap-1.5 text-xs" style={{ color: "var(--danger)" }} role="alert">
              <AlertCircle size={13} className="shrink-0" aria-hidden />
              <span className="flex-1">未解析到可用清晰度变体</span>
              <button
                type="button"
                className="flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5"
                style={btnStyle}
                onClick={() => onRetry(item.key)}
                disabled={busy}
              >
                <RotateCcw size={12} aria-hidden /> 重新解析
              </button>
            </div>
          ) : (
            <div>
              <div className="mb-1 text-xs" style={{ color: "var(--muted)" }}>
                选择清晰度（共 {info.variants.length} 个变体）
              </div>
              <div
                role="radiogroup"
                aria-label={`${displayTitle} 的清晰度选择`}
                className="flex max-h-44 flex-col gap-1 overflow-auto rounded-lg p-1"
                style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
              >
                {info.variants.map((v) => {
                  const checked = v.id === item.selectedVariantId;
                  const bw = formatBandwidth(v.bandwidth);
                  return (
                    <label
                      key={v.id}
                      className="flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-xs transition-colors"
                      style={{
                        background: checked ? "var(--brand-soft)" : "transparent",
                        color: "var(--text)",
                        cursor: busy ? "default" : "pointer",
                      }}
                    >
                      <input
                        type="radio"
                        name={`stream-variant-${uid}`}
                        checked={checked}
                        disabled={busy}
                        onChange={() => onSelectVariant(item.key, v.id)}
                      />
                      <span className="font-medium">{v.label}</span>
                      {v.resolution && (
                        <span
                          className="rounded px-1.5 py-0.5 font-mono text-[11px]"
                          style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
                        >
                          {v.resolution}
                        </span>
                      )}
                      {bw && (
                        <span className="shrink-0 font-mono" style={{ color: "var(--muted)" }}>
                          {bw}
                        </span>
                      )}
                      {v.codecs && (
                        <span
                          className="min-w-0 truncate font-mono text-[11px]"
                          style={{ color: "var(--muted)" }}
                          title={v.codecs}
                        >
                          {v.codecs}
                        </span>
                      )}
                      {v.encrypted && (
                        <span
                          className="ml-auto inline-flex shrink-0 items-center gap-0.5 rounded px-1 py-0.5 text-[10px] font-medium"
                          style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
                        >
                          <Lock size={10} aria-hidden /> AES-128
                        </span>
                      )}
                    </label>
                  );
                })}
              </div>
            </div>
          )}

          {item.error && (
            <div className="flex items-start gap-1.5 text-xs" style={{ color: "var(--danger)" }} role="alert">
              <AlertCircle size={13} className="mt-0.5 shrink-0" aria-hidden />
              <span className="min-w-0 flex-1 break-all">{item.error}</span>
              <button
                type="button"
                className="flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5"
                style={btnStyle}
                onClick={() => onRetry(item.key)}
                disabled={busy}
              >
                <RotateCcw size={12} aria-hidden /> 重新解析
              </button>
            </div>
          )}
        </div>
      )}
    </li>
  );
});
