import { memo, useId, useMemo, useState } from "react";
import { AlertCircle, Clock, Film, Loader2, Music, RotateCcw, Settings, User, X } from "lucide-react";
import type { MediaFormat, MediaInfo } from "../../lib/api";
import { formatBytes, formatDuration } from "../../lib/format";
import { useTasks } from "../../stores/tasks";

export type MediaStatus = "pending" | "loading" | "ready" | "error";

/** 新建任务弹窗里的一个在线视频页面来源(yt-dlp 解析)。 */
export interface MediaItem {
  key: string;
  url: string;
  /** 解析前显示的名称(通常为 URL),解析后为视频标题 */
  label: string;
  status: MediaStatus;
  info: MediaInfo | null;
  selectedFormatId: string;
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

function isMissingYtdlp(msg: string | null): boolean {
  if (!msg) return false;
  const lower = msg.toLowerCase();
  const mentionsTool = lower.includes("yt-dlp") || lower.includes("ytdlp") || msg.includes("解析内核");
  const looksMissing =
    msg.includes("未检测到") ||
    msg.includes("未安装") ||
    msg.includes("缺少") ||
    msg.includes("请安装") ||
    msg.includes("找不到") ||
    msg.includes("不存在") ||
    msg.includes("缺失") ||
    lower.includes("not found") ||
    lower.includes("missing") ||
    lower.includes("no such file");
  return mentionsTool && looksMissing;
}

function safeHttpUrl(raw: string | null): string | null {
  if (!raw) return null;
  try {
    const u = new URL(raw);
    return u.protocol === "http:" || u.protocol === "https:" ? u.toString() : null;
  } catch {
    return null;
  }
}

function FormatOption({
  format,
  name,
  checked,
  disabled,
  onSelect,
}: {
  format: MediaFormat;
  name: string;
  checked: boolean;
  disabled: boolean;
  onSelect: () => void;
}) {
  return (
    <label
      className="flex items-center gap-2 rounded-md px-2 py-1.5 text-xs transition-colors"
      style={{
        background: checked ? "var(--brand-soft)" : "transparent",
        color: "var(--text)",
        cursor: disabled ? "default" : "pointer",
      }}
    >
      <input type="radio" name={name} checked={checked} disabled={disabled} onChange={onSelect} />
      <span className="min-w-0 flex-1 truncate font-medium" title={format.label}>
        {format.label}
      </span>
      {format.audioOnly && (
        <span
          className="inline-flex shrink-0 items-center gap-0.5 rounded px-1.5 py-0.5 text-[10px] font-medium"
          style={{ background: "var(--badge-hls-soft)", color: "var(--badge-hls)" }}
        >
          <Music size={10} aria-hidden /> 纯音频
        </span>
      )}
      {format.resolution && (
        <span
          className="shrink-0 rounded px-1.5 py-0.5 font-mono text-[11px]"
          style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
        >
          {format.resolution}
        </span>
      )}
      {format.ext && (
        <span
          className="shrink-0 rounded px-1.5 py-0.5 font-mono text-[10px] uppercase"
          style={{ color: "var(--muted)", border: "1px solid var(--line)" }}
        >
          {format.ext}
        </span>
      )}
      <span className="shrink-0 font-mono" style={{ color: "var(--muted)" }}>
        {format.filesize !== null && format.filesize > 0 ? formatBytes(format.filesize) : "大小未知"}
      </span>
    </label>
  );
}

export const MediaCard = memo(function MediaCard({
  item,
  busy,
  onSelectFormat,
  onFileNameChange,
  onRemove,
  onRetry,
  onOpenSettings,
}: {
  item: MediaItem;
  busy: boolean;
  onSelectFormat: (key: string, formatId: string) => void;
  onFileNameChange: (key: string, fileName: string) => void;
  onRemove: (key: string) => void;
  onRetry: (key: string) => void;
  onOpenSettings?: () => void;
}) {
  const uid = useId();
  const [brokenThumbUrl, setBrokenThumbUrl] = useState<string | null>(null);
  const { info, status } = item;
  const displayTitle = info?.title || item.label;
  const thumbUrl = safeHttpUrl(info?.thumbnail ?? null);
  const showThumb = thumbUrl !== null && brokenThumbUrl !== thumbUrl;
  const missingYtdlp = isMissingYtdlp(item.error);

  const { videoFormats, audioFormats } = useMemo(() => {
    const video: MediaFormat[] = [];
    const audio: MediaFormat[] = [];
    for (const f of info?.formats ?? []) {
      if (f.audioOnly) audio.push(f);
      else video.push(f);
    }
    return { videoFormats: video, audioFormats: audio };
  }, [info]);

  const goSettings = () => {
    if (onOpenSettings) {
      onOpenSettings();
    } else {
      const store = useTasks.getState();
      store.setView("settings");
      store.closeNewTask();
    }
  };

  return (
    <li className="rounded-lg p-2.5" style={{ border: "1px solid var(--line)" }}>
      <div className="flex items-center gap-2">
        <Film size={17} aria-hidden style={{ color: "var(--badge-video)", flexShrink: 0 }} />
        <span
          className="shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium"
          style={{ background: "var(--badge-video-soft)", color: "var(--badge-video)" }}
        >
          在线视频
        </span>
        <span className="min-w-0 flex-1 truncate font-medium" title={displayTitle}>
          {displayTitle}
        </span>
        {info?.duration !== null && info?.duration !== undefined && (
          <span
            className="inline-flex shrink-0 items-center gap-1 font-mono text-xs"
            style={{ color: "var(--muted)" }}
          >
            <Clock size={12} aria-hidden />
            {formatDuration(info.duration)}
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
          正在调用 yt-dlp 解析视频信息…
        </div>
      )}

      {status === "error" && (
        <div className="mt-1.5 flex flex-col gap-1.5 text-xs" style={{ color: "var(--danger)" }} role="alert">
          <div className="flex items-start gap-1.5">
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
          {missingYtdlp && (
            <div className="pl-5">
              <button
                type="button"
                className="inline-flex cursor-pointer items-center gap-1.5 rounded-md border-0 px-2.5 py-1 text-xs font-medium text-white"
                style={{ background: "var(--brand)" }}
                onClick={goSettings}
                disabled={busy}
              >
                <Settings size={13} aria-hidden /> 前往设置安装 yt-dlp 内核
              </button>
            </div>
          )}
        </div>
      )}

      {status === "ready" && info && (
        <div className="mt-2.5 flex flex-col gap-2.5">
          {(showThumb || info.uploader || info.duration !== null) && (
            <div
              className="flex items-center gap-3 rounded-lg p-2"
              style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
            >
              {showThumb && (
                <img
                  src={thumbUrl}
                  alt={`${info.title} 缩略图`}
                  referrerPolicy="no-referrer"
                  loading="lazy"
                  className="h-16 w-28 shrink-0 rounded-md object-cover"
                  style={{ background: "var(--panel)" }}
                  onError={() => setBrokenThumbUrl(thumbUrl)}
                />
              )}
              <div className="min-w-0 flex-1">
                <div className="truncate text-sm font-medium" title={info.title}>
                  {info.title}
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs" style={{ color: "var(--muted)" }}>
                  {info.uploader && (
                    <span className="inline-flex min-w-0 items-center gap-1 truncate">
                      <User size={12} className="shrink-0" aria-hidden />
                      <span className="truncate">{info.uploader}</span>
                    </span>
                  )}
                  {info.duration !== null && (
                    <span className="inline-flex items-center gap-1 font-mono">
                      <Clock size={12} aria-hidden />
                      {formatDuration(info.duration)}
                    </span>
                  )}
                </div>
              </div>
            </div>
          )}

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

          {info.formats.length === 0 ? (
            <div className="flex items-center gap-1.5 text-xs" style={{ color: "var(--danger)" }} role="alert">
              <AlertCircle size={13} className="shrink-0" aria-hidden />
              <span className="flex-1">未解析到可用格式</span>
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
                选择清晰度 / 音轨（共 {info.formats.length} 个格式）
              </div>
              <div
                role="radiogroup"
                aria-label={`${displayTitle} 的格式选择`}
                className="flex max-h-52 flex-col gap-1 overflow-auto rounded-lg p-1"
                style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
              >
                {videoFormats.length > 0 && (
                  <>
                    {audioFormats.length > 0 && (
                      <div className="px-2 pt-1 text-[11px] font-medium" style={{ color: "var(--muted)" }}>
                        视频清晰度（{videoFormats.length}）
                      </div>
                    )}
                    {videoFormats.map((f) => (
                      <FormatOption
                        key={f.formatId}
                        format={f}
                        name={`media-format-${uid}`}
                        checked={f.formatId === item.selectedFormatId}
                        disabled={busy}
                        onSelect={() => onSelectFormat(item.key, f.formatId)}
                      />
                    ))}
                  </>
                )}
                {audioFormats.length > 0 && (
                  <>
                    {videoFormats.length > 0 && (
                      <div
                        className="mt-1 px-2 pt-1 text-[11px] font-medium"
                        style={{ color: "var(--muted)", borderTop: "1px solid var(--line)" }}
                      >
                        纯音频（{audioFormats.length}）
                      </div>
                    )}
                    {audioFormats.map((f) => (
                      <FormatOption
                        key={f.formatId}
                        format={f}
                        name={`media-format-${uid}`}
                        checked={f.formatId === item.selectedFormatId}
                        disabled={busy}
                        onSelect={() => onSelectFormat(item.key, f.formatId)}
                      />
                    ))}
                  </>
                )}
              </div>
            </div>
          )}

          {item.error && (
            <div className="flex flex-col gap-1.5 text-xs" style={{ color: "var(--danger)" }} role="alert">
              <div className="flex items-start gap-1.5">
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
              {missingYtdlp && (
                <div className="pl-5">
                  <button
                    type="button"
                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-md border-0 px-2.5 py-1 text-xs font-medium text-white"
                    style={{ background: "var(--brand)" }}
                    onClick={goSettings}
                    disabled={busy}
                  >
                    <Settings size={13} aria-hidden /> 前往设置安装 yt-dlp 内核
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </li>
  );
});
