import { useCallback, useEffect, useId, useRef, useState, useSyncExternalStore } from "react";
import {
  Activity,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Copy,
  File as FileIcon,
  FolderOpen,
  Layers,
  Loader2,
  Pause,
  Play,
  ShieldCheck,
  Square,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import {
  api,
  errorText,
  type HashAlgorithm,
  type HashVerifyResult,
  type SegmentProgress,
  type Task,
} from "../../lib/api";
import {
  categoryLabel,
  formatBytes,
  formatEta,
  formatSpeed,
  isHuggingFaceUrl,
  percent,
} from "../../lib/format";
import { getLive, subscribeLive, useTasks } from "../../stores/tasks";
import { toast } from "../../components/toast";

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

function formatTimestamp(ts: number): string {
  if (!Number.isFinite(ts) || ts <= 0) return "-";
  const ms = ts > 1e12 ? ts : ts * 1000;
  return new Date(ms).toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  });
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

function buildSmoothCurvePath(pts: { x: number; y: number }[]): string {
  if (pts.length === 0) return "";
  if (pts.length === 1) return `M ${pts[0].x.toFixed(1)} ${pts[0].y.toFixed(1)}`;
  let d = `M ${pts[0].x.toFixed(1)} ${pts[0].y.toFixed(1)}`;
  for (let i = 1; i < pts.length; i++) {
    const prev = pts[i - 1];
    const curr = pts[i];
    const midX = (prev.x + curr.x) / 2;
    // 水平切线三次贝塞尔曲线,确保不会出现超出峰值或低于 0 的过冲
    d += ` C ${midX.toFixed(1)} ${prev.y.toFixed(1)}, ${midX.toFixed(1)} ${curr.y.toFixed(1)}, ${curr.x.toFixed(1)} ${curr.y.toFixed(1)}`;
  }
  return d;
}

function SpeedChart({ history, currentSpeed }: { history: number[]; currentSpeed: number }) {
  const gradId = useId();
  const width = 400;
  const height = 116;
  const pad = { top: 12, right: 10, bottom: 18, left: 70 };
  const plotW = width - pad.left - pad.right;
  const plotH = height - pad.top - pad.bottom;

  const rawMax = history.reduce((m, v) => (v > m ? v : m), 0);
  const peak = rawMax > 0 ? Math.max(rawMax * 1.15, 1024) : 1024;
  const baselineY = pad.top + plotH;

  const points =
    history.length === 1
      ? [
          { x: pad.left, y: baselineY - (history[0] / peak) * plotH },
          { x: pad.left + plotW, y: baselineY - (history[0] / peak) * plotH },
        ]
      : history.map((v, i) => {
          const x = pad.left + (i / (history.length - 1)) * plotW;
          const y = baselineY - Math.min(1, Math.max(0, v / peak)) * plotH;
          return { x, y };
        });

  const linePath = buildSmoothCurvePath(points);
  const areaPath =
    points.length > 0
      ? `${linePath} L ${points[points.length - 1].x.toFixed(1)} ${baselineY.toFixed(1)} L ${points[0].x.toFixed(1)} ${baselineY.toFixed(1)} Z`
      : "";
  const lastPt = points.length > 0 ? points[points.length - 1] : null;

  return (
    <section
      aria-label="实时速度曲线"
      className="rounded-xl p-3"
      style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
    >
      <div className="mb-2 flex items-center justify-between gap-2 text-xs">
        <span className="inline-flex items-center gap-1.5 font-semibold" style={{ color: "var(--text)" }}>
          <Activity size={14} aria-hidden style={{ color: "var(--brand)" }} />
          实时速度曲线
        </span>
        <span className="tabular-nums" style={{ color: "var(--muted)" }}>
          当前 <strong style={{ color: "var(--brand)" }}>{formatSpeed(currentSpeed)}</strong>
          {" · "}峰值 {rawMax > 0 ? formatSpeed(rawMax) : "-"}
        </span>
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="h-28 w-full overflow-visible"
        role="img"
        aria-label={`实时下载速度曲线，当前 ${formatSpeed(currentSpeed)}，峰值 ${rawMax > 0 ? formatSpeed(rawMax) : "无"}`}
      >
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--brand)" stopOpacity="0.3" />
            <stop offset="100%" stopColor="var(--brand)" stopOpacity="0.02" />
          </linearGradient>
        </defs>

        {[0, 0.5, 1].map((t) => {
          const y = pad.top + t * plotH;
          const label = t === 1 ? "0 B/s" : formatSpeed(peak * (1 - t));
          return (
            <g key={t}>
              <line
                x1={pad.left}
                x2={pad.left + plotW}
                y1={y}
                y2={y}
                stroke="var(--line)"
                strokeWidth="1"
                strokeDasharray={t === 1 ? undefined : "3 3"}
              />
              <text
                x={pad.left - 8}
                y={y + 3.5}
                textAnchor="end"
                fontSize="10"
                fill="var(--muted)"
              >
                {label}
              </text>
            </g>
          );
        })}

        {history.length === 0 ? (
          <text
            x={pad.left + plotW / 2}
            y={pad.top + plotH / 2 + 4}
            textAnchor="middle"
            fontSize="11"
            fill="var(--muted)"
          >
            暂无实时速度采样
          </text>
        ) : (
          <>
            <path d={areaPath} fill={`url(#${gradId})`} />
            <path
              d={linePath}
              fill="none"
              stroke="var(--brand)"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
            {lastPt && (
              <circle
                cx={lastPt.x}
                cy={lastPt.y}
                r="3.2"
                fill="var(--brand)"
                stroke="var(--panel)"
                strokeWidth="1.5"
              />
            )}
          </>
        )}

        <text
          x={pad.left}
          y={height - 3}
          textAnchor="start"
          fontSize="10"
          fill="var(--muted)"
        >
          较早
        </text>
        <text
          x={pad.left + plotW}
          y={height - 3}
          textAnchor="end"
          fontSize="10"
          fill="var(--muted)"
        >
          现在
        </text>
      </svg>
    </section>
  );
}

function SegmentVisualizer({
  task,
  segments,
  activeThreads,
  downloading,
  done,
  pct,
}: {
  task: Task;
  segments: SegmentProgress[];
  activeThreads: number | undefined;
  downloading: boolean;
  done: boolean;
  pct: number;
}) {
  const [expanded, setExpanded] = useState(segments.length > 0 && segments.length <= 8);

  const maxEnd = segments.reduce((m, s) => (s.end > m ? s.end : m), 0);
  const total = task.size && task.size > 0 ? task.size : Math.max(maxEnd + 1, 1);
  const completedCount = segments.filter((s) => {
    const len = s.end >= s.start ? s.end - s.start + 1 : 0;
    return len > 0 && s.downloaded >= len;
  }).length;
  const threadBadge =
    activeThreads !== undefined && activeThreads > 0
      ? `${activeThreads} 线程活跃`
      : segments.length > 0
        ? `${completedCount}/${segments.length} 段完成`
        : `${task.connections} 线程配置`;

  return (
    <section
      aria-label="多线程分段状态"
      className="rounded-xl p-3"
      style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
    >
      <div className="mb-2 flex items-center justify-between gap-2 text-xs">
        <span className="inline-flex items-center gap-1.5 font-semibold" style={{ color: "var(--text)" }}>
          <Layers size={14} aria-hidden style={{ color: "var(--brand)" }} />
          多线程分段
        </span>
        <span
          className="rounded-full px-2 py-0.5 text-[11px] font-semibold tabular-nums"
          style={{
            background: downloading ? "var(--brand-soft)" : "var(--panel)",
            color: downloading ? "var(--brand)" : "var(--muted)",
            border: downloading ? undefined : "1px solid var(--line)",
          }}
        >
          {threadBadge}
        </span>
      </div>

      {segments.length > 0 ? (
        <>
          <div
            role="img"
            aria-label={`分段进度轨道，共 ${segments.length} 段，已完成 ${completedCount} 段`}
            className="relative h-5 overflow-hidden rounded-md"
            style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
          >
            {segments.map((seg, i) => {
              const segLen = seg.end >= seg.start ? seg.end - seg.start + 1 : 0;
              if (segLen <= 0) return null;
              const leftPct = Math.min(100, Math.max(0, (seg.start / total) * 100));
              const widthPct = Math.min(100 - leftPct, Math.max(0, (segLen / total) * 100));
              const fillPct = Math.min(100, Math.max(0, (seg.downloaded / segLen) * 100));
              const segDone = fillPct >= 99.95;
              const tooltip = `分段 #${i + 1}: ${formatBytes(seg.start)} – ${formatBytes(seg.end)} (${fillPct.toFixed(1)}%)`;
              return (
                <div
                  key={`${seg.start}-${seg.end}-${i}`}
                  title={tooltip}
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
                      transition: "width 140ms linear",
                    }}
                  />
                </div>
              );
            })}
          </div>

          <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[11px]" style={{ color: "var(--muted)" }}>
            <div className="flex items-center gap-3">
              <span className="inline-flex items-center gap-1">
                <span className="inline-block h-2 w-2 rounded-sm" style={{ background: "var(--ok)" }} />
                已完成
              </span>
              <span className="inline-flex items-center gap-1">
                <span className="inline-block h-2 w-2 rounded-sm" style={{ background: "var(--brand)" }} />
                下载中
              </span>
              <span className="inline-flex items-center gap-1">
                <span className="inline-block h-2 w-2 rounded-sm" style={{ background: "var(--panel)", border: "1px solid var(--line)" }} />
                等待中
              </span>
            </div>

            <button
              type="button"
              aria-expanded={expanded}
              onClick={() => setExpanded((v) => !v)}
              className="inline-flex cursor-pointer items-center gap-1 rounded border-0 bg-transparent px-1 py-0.5 text-[11px] font-medium hover:bg-[var(--panel-hover)]"
              style={{ color: "var(--brand)" }}
            >
              {expanded ? "收起明细" : `展开明细 (${segments.length})`}
              {expanded ? <ChevronUp size={12} aria-hidden /> : <ChevronDown size={12} aria-hidden />}
            </button>
          </div>

          {expanded && (
            <div
              className="mt-2 max-h-48 overflow-auto rounded-lg"
              style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
            >
              {segments.map((seg, i) => {
                const segLen = seg.end >= seg.start ? seg.end - seg.start + 1 : 0;
                const clampedDone = Math.min(seg.downloaded, segLen);
                const fillPct = segLen > 0 ? Math.min(100, Math.max(0, (clampedDone / segLen) * 100)) : 0;
                const segDone = fillPct >= 99.95;
                return (
                  <div
                    key={`${seg.start}-${seg.end}-${i}`}
                    className="grid grid-cols-[34px_1fr_auto] items-center gap-2 px-2.5 py-1.5 font-mono text-[11px] tabular-nums"
                    style={{
                      borderBottom: i < segments.length - 1 ? "1px solid var(--line)" : undefined,
                    }}
                  >
                    <span style={{ color: "var(--muted)" }}>#{String(i + 1).padStart(2, "0")}</span>
                    <div className="min-w-0">
                      <div className="truncate" style={{ color: "var(--text)" }}>
                        {formatBytes(seg.start)} – {formatBytes(seg.end)}
                      </div>
                      <div className="mt-0.5 h-1 overflow-hidden rounded-full" style={{ background: "var(--line)" }}>
                        <div
                          className="h-full rounded-full"
                          style={{
                            width: `${fillPct}%`,
                            background: segDone ? "var(--ok)" : "var(--brand)",
                          }}
                        />
                      </div>
                    </div>
                    <div className="text-right">
                      <div style={{ color: segDone ? "var(--ok)" : "var(--brand)", fontWeight: 600 }}>
                        {fillPct.toFixed(1)}%
                      </div>
                      <div style={{ color: "var(--muted)" }}>
                        {formatBytes(clampedDone)} / {formatBytes(segLen)}
                      </div>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </>
      ) : (
        <div className="space-y-1.5">
          <div
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(pct)}
            aria-label={`${task.fileName} 整体进度`}
            className="h-3 overflow-hidden rounded-md"
            style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
          >
            <div
              className="h-full"
              style={{
                width: `${pct}%`,
                background:
                  task.status === "error"
                    ? "var(--danger)"
                    : done
                      ? "var(--ok)"
                      : "var(--brand)",
              }}
            />
          </div>
          <p className="m-0 text-xs" style={{ color: "var(--muted)" }}>
            {done
              ? "全部数据已落盘。"
              : downloading
                ? "单连接下载中，或等待分段进度推送。"
                : "任务未在下载中，暂无实时分段数据。"}
          </p>
        </div>
      )}
    </section>
  );
}

function HashVerifyPanel({ task, done }: { task: Task; done: boolean }) {
  const [algorithm, setAlgorithm] = useState<HashAlgorithm>("sha256");
  const [expected, setExpected] = useState<string>(task.expectedSha256 ?? "");
  const [verifying, setVerifying] = useState(false);
  const [result, setResult] = useState<HashVerifyResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  const handleVerify = async () => {
    setVerifying(true);
    setError(null);
    try {
      const trimmed = expected.trim();
      const res = await api.verifyTaskHash(task.id, algorithm, trimmed ? trimmed : undefined);
      setResult(res);
    } catch (e) {
      setResult(null);
      setError(errorText(e));
    } finally {
      setVerifying(false);
    }
  };

  return (
    <section
      aria-label="文件完整性校验"
      className="rounded-xl p-3"
      style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
    >
      <div className="mb-2.5 flex items-center justify-between gap-2 text-xs">
        <span className="inline-flex items-center gap-1.5 font-semibold" style={{ color: "var(--text)" }}>
          <ShieldCheck size={14} aria-hidden style={{ color: "var(--brand)" }} />
          文件完整性校验
        </span>
        {!done && (
          <span style={{ color: "var(--warn)" }}>下载完成后校验更准确</span>
        )}
      </div>

      <div className="flex flex-col gap-2">
        <div className="flex items-center gap-2">
          <label className="sr-only" htmlFor={`hash-algo-${task.id}`}>
            校验算法
          </label>
          <select
            id={`hash-algo-${task.id}`}
            value={algorithm}
            onChange={(e) => setAlgorithm(e.target.value as HashAlgorithm)}
            className="shrink-0 cursor-pointer rounded-lg px-2.5 py-1.5 text-xs font-medium"
            style={{
              background: "var(--panel)",
              border: "1px solid var(--line)",
              color: "var(--text)",
            }}
          >
            <option value="sha256">SHA-256</option>
            <option value="md5">MD5</option>
          </select>

          <button
            type="button"
            disabled={verifying}
            onClick={() => void handleVerify()}
            className="ml-auto inline-flex cursor-pointer items-center gap-1.5 rounded-lg border-0 bg-[var(--brand)] px-3 py-1.5 text-xs font-medium text-white transition-colors hover:bg-[var(--brand-hover)] disabled:cursor-default disabled:opacity-60"
          >
            {verifying ? <Loader2 size={13} className="animate-spin" aria-hidden /> : <ShieldCheck size={13} aria-hidden />}
            {verifying ? "校验中…" : "开始校验"}
          </button>
        </div>

        <label className="block">
          <span className="sr-only">预期哈希值</span>
          <input
            value={expected}
            onChange={(e) => setExpected(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !verifying) void handleVerify();
            }}
            placeholder={
              algorithm === "sha256"
                ? "可选：输入预期 SHA-256 哈希值进行比对"
                : "可选：输入预期 MD5 哈希值进行比对"
            }
            className="w-full rounded-lg px-2.5 py-1.5 font-mono text-xs"
            style={{
              background: "var(--panel)",
              border: "1px solid var(--line)",
              color: "var(--text)",
            }}
          />
        </label>

        {error && (
          <div
            role="alert"
            className="flex items-start gap-1.5 rounded-lg p-2 text-xs"
            style={{
              background: "color-mix(in srgb, var(--danger) 10%, var(--panel))",
              border: "1px solid var(--danger)",
              color: "var(--danger)",
            }}
          >
            <XCircle size={14} className="mt-0.5 shrink-0" aria-hidden />
            <span className="break-all">{error}</span>
          </div>
        )}

        {result && (
          <div
            role="status"
            className="rounded-lg p-2.5 text-xs"
            style={{
              background:
                result.matched === true
                  ? "color-mix(in srgb, var(--ok) 6%, var(--panel))"
                  : result.matched === false
                    ? "color-mix(in srgb, var(--danger) 6%, var(--panel))"
                    : "var(--panel)",
              border:
                result.matched === true
                  ? "1px solid var(--ok)"
                  : result.matched === false
                    ? "1px solid var(--danger)"
                    : "1px solid var(--line)",
            }}
          >
            <div
              className="mb-1.5 flex items-center gap-1.5 font-semibold"
              style={{
                color:
                  result.matched === true
                    ? "var(--ok)"
                    : result.matched === false
                      ? "var(--danger)"
                      : "var(--text)",
              }}
            >
              {result.matched === true ? (
                <>
                  <CheckCircle2 size={14} aria-hidden />
                  校验通过：{result.algorithm.toUpperCase()} 匹配
                </>
              ) : result.matched === false ? (
                <>
                  <XCircle size={14} aria-hidden />
                  校验失败：{result.algorithm.toUpperCase()} 不匹配
                </>
              ) : (
                <>
                  <ShieldCheck size={14} aria-hidden style={{ color: "var(--brand)" }} />
                  已计算 {result.algorithm.toUpperCase()}（未提供预期值）
                </>
              )}
            </div>

            <div className="flex items-start gap-1.5">
              <code
                className="min-w-0 flex-1 select-all break-all rounded px-2 py-1 font-mono text-[11px]"
                style={{ background: "var(--bg)", color: "var(--text)" }}
              >
                {result.actual}
              </code>
              <button
                type="button"
                aria-label="复制实际哈希"
                title="复制实际哈希"
                onClick={() => void copyText(result.actual, "已复制哈希值")}
                className="icon-btn shrink-0"
              >
                <Copy size={14} />
              </button>
            </div>

            {result.matched === false && result.expected && (
              <div className="mt-1.5 break-all font-mono text-[11px]" style={{ color: "var(--muted)" }}>
                预期：{result.expected}
              </div>
            )}
          </div>
        )}
      </div>
    </section>
  );
}

function DrawerContent({ task, onClose }: { task: Task; onClose: () => void }) {
  const live = useLive(task.id);
  const titleId = useId();
  const closeBtnRef = useRef<HTMLButtonElement>(null);
  const [entered, setEntered] = useState(false);

  useEffect(() => {
    const prevFocus = document.activeElement as HTMLElement | null;
    closeBtnRef.current?.focus();
    const raf = requestAnimationFrame(() => setEntered(true));
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    return () => {
      cancelAnimationFrame(raf);
      document.removeEventListener("keydown", onKeyDown);
      prevFocus?.focus?.();
    };
  }, [onClose]);

  const downloading = task.status === "downloading";
  const seeding = task.status === "seeding";
  const done = task.status === "completed" || seeding;
  const downloaded = downloading && live ? live.downloaded : task.downloaded;
  const uploaded = live?.uploaded ?? task.uploaded;
  const speed = downloading && live ? live.speed : 0;
  const pct = done ? 100 : percent(downloaded, task.size);
  const badges = getBadges(task);
  const segments = live?.segments ?? [];
  const speedHistory = live?.speedHistory ?? [];
  const run = (p: Promise<unknown>) => p.catch((e) => toast(errorText(e)));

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
      ? "color-mix(in srgb, var(--danger) 10%, var(--panel))"
      : task.status === "paused"
        ? "var(--warn-soft)"
        : "var(--brand-soft)";

  return (
    <div className="fixed inset-0 z-40 flex justify-end">
      <div
        aria-hidden
        onClick={onClose}
        className="absolute inset-0 transition-opacity duration-200"
        style={{
          background: "rgba(15, 23, 42, 0.42)",
          opacity: entered ? 1 : 0,
        }}
      />

      <aside
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        className="relative z-10 flex h-full w-full max-w-[460px] flex-col transition-transform duration-200 ease-out"
        style={{
          background: "var(--panel)",
          borderLeft: "1px solid var(--line)",
          boxShadow: "var(--shadow-lg)",
          transform: entered ? "translateX(0)" : "translateX(28px)",
        }}
      >
        <div
          className="flex shrink-0 items-start gap-2.5 px-4 py-3.5"
          style={{ borderBottom: "1px solid var(--line)" }}
        >
          <div className="min-w-0 flex-1">
            <h2
              id={titleId}
              className="m-0 break-all text-base leading-snug font-semibold"
              style={{ color: "var(--text)" }}
            >
              {task.fileName}
            </h2>
            <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
              <span
                className="rounded px-1.5 py-0.5 text-[11px] leading-none font-semibold"
                style={{ background: statusBg, color: statusColor }}
              >
                {STATUS_TEXT[task.status]}
              </span>
              {badges.map((b) => (
                <span
                  key={b.label}
                  title={b.title}
                  className="rounded px-1.5 py-0.5 text-[11px] leading-none font-semibold"
                  style={{ background: b.bg, color: b.color }}
                >
                  {b.label}
                </span>
              ))}
              <span
                className="rounded px-1.5 py-0.5 text-[11px] leading-none"
                style={{
                  background: "var(--bg)",
                  border: "1px solid var(--line)",
                  color: "var(--muted)",
                }}
              >
                {categoryLabel(task.category)}
              </span>
            </div>
          </div>

          <button
            ref={closeBtnRef}
            type="button"
            aria-label="关闭详情"
            onClick={onClose}
            className="icon-btn shrink-0"
          >
            <X size={18} />
          </button>
        </div>

        <div className="flex-1 space-y-3 overflow-y-auto p-4">
          <div className="grid grid-cols-3 gap-2">
            <div
              className="rounded-lg px-3 py-2"
              style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
            >
              <div className="text-[11px]" style={{ color: "var(--muted)" }}>
                完成进度
              </div>
              <div className="mt-0.5 text-sm font-semibold tabular-nums" style={{ color: done ? "var(--ok)" : "var(--text)" }}>
                {task.size || done ? `${pct.toFixed(1)}%` : "-"}
              </div>
            </div>
            <div
              className="rounded-lg px-3 py-2"
              style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
            >
              <div className="text-[11px]" style={{ color: "var(--muted)" }}>
                {seeding ? "上传速度" : "下载速度"}
              </div>
              <div className="mt-0.5 text-sm font-semibold tabular-nums" style={{ color: "var(--brand)" }}>
                {seeding ? formatSpeed(live?.upSpeed ?? 0) : formatSpeed(speed)}
              </div>
            </div>
            <div
              className="rounded-lg px-3 py-2"
              style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
            >
              <div className="text-[11px]" style={{ color: "var(--muted)" }}>
                剩余时间
              </div>
              <div className="mt-0.5 text-sm font-semibold tabular-nums" style={{ color: "var(--text)" }}>
                {downloading && task.size ? formatEta(task.size - downloaded, speed) : "-"}
              </div>
            </div>
          </div>

          {task.status === "error" && task.error && (
            <div
              role="alert"
              className="rounded-lg px-3 py-2 text-xs break-all"
              style={{
                background: "color-mix(in srgb, var(--danger) 10%, var(--panel))",
                border: "1px solid var(--danger)",
                color: "var(--danger)",
              }}
            >
              错误详情：{task.error}
            </div>
          )}

          <SegmentVisualizer
            task={task}
            segments={segments}
            activeThreads={live?.activeThreads}
            downloading={downloading}
            done={done}
            pct={pct}
          />

          <SpeedChart history={speedHistory} currentSpeed={speed} />

          <section
            aria-label="任务元数据"
            className="rounded-xl p-3"
            style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
          >
            <h3 className="m-0 mb-2 text-xs font-semibold" style={{ color: "var(--text)" }}>
              任务信息
            </h3>
            <dl className="m-0 grid grid-cols-[72px_1fr] gap-x-2 gap-y-2 text-xs">
              <dt style={{ color: "var(--muted)" }}>原始链接</dt>
              <dd className="m-0 flex min-w-0 items-start gap-1">
                <span className="max-h-16 min-w-0 flex-1 select-all overflow-auto break-all font-mono text-[11px]" style={{ color: "var(--text)" }}>
                  {task.url}
                </span>
                <button
                  type="button"
                  aria-label="复制原始链接"
                  title="复制原始链接"
                  onClick={() => void copyText(task.url, "已复制下载链接")}
                  className="icon-btn h-6 w-6 shrink-0"
                >
                  <Copy size={13} />
                </button>
              </dd>

              <dt style={{ color: "var(--muted)" }}>保存目录</dt>
              <dd className="m-0 flex min-w-0 items-start gap-1">
                <span className="min-w-0 flex-1 select-all break-all" style={{ color: "var(--text)" }}>
                  {task.dir}
                </span>
                <button
                  type="button"
                  aria-label="打开保存目录"
                  title="打开保存目录"
                  onClick={() => void run(api.revealTaskFile(task.id))}
                  className="icon-btn h-6 w-6 shrink-0"
                >
                  <FolderOpen size={13} />
                </button>
              </dd>

              <dt style={{ color: "var(--muted)" }}>文件大小</dt>
              <dd className="m-0 tabular-nums" style={{ color: "var(--text)" }}>
                {task.size !== null ? formatBytes(task.size) : "未知"}
              </dd>

              <dt style={{ color: "var(--muted)" }}>已下载</dt>
              <dd className="m-0 tabular-nums" style={{ color: "var(--text)" }}>
                {formatBytes(downloaded)}
                {uploaded > 0 || task.kind === "bt" ? ` · 已上传 ${formatBytes(uploaded)}` : ""}
              </dd>

              <dt style={{ color: "var(--muted)" }}>连接数</dt>
              <dd className="m-0 tabular-nums" style={{ color: "var(--text)" }}>
                {task.connections}
                {live?.peers !== undefined ? ` · 当前节点 ${live.peers}` : ""}
              </dd>

              {task.infoHash && (
                <>
                  <dt style={{ color: "var(--muted)" }}>Info Hash</dt>
                  <dd className="m-0 flex min-w-0 items-center gap-1">
                    <span className="min-w-0 flex-1 select-all break-all font-mono text-[11px]" style={{ color: "var(--text)" }}>
                      {task.infoHash}
                    </span>
                    <button
                      type="button"
                      aria-label="复制 Info Hash"
                      title="复制 Info Hash"
                      onClick={() => void copyText(task.infoHash ?? "", "已复制 Info Hash")}
                      className="icon-btn h-6 w-6 shrink-0"
                    >
                      <Copy size={13} />
                    </button>
                  </dd>
                </>
              )}

              {task.referer && (
                <>
                  <dt style={{ color: "var(--muted)" }}>Referer</dt>
                  <dd className="m-0 flex min-w-0 items-start gap-1">
                    <span className="min-w-0 flex-1 select-all break-all font-mono text-[11px]" style={{ color: "var(--text)" }}>
                      {task.referer}
                    </span>
                    <button
                      type="button"
                      aria-label="复制 Referer"
                      title="复制 Referer"
                      onClick={() => void copyText(task.referer ?? "", "已复制 Referer")}
                      className="icon-btn h-6 w-6 shrink-0"
                    >
                      <Copy size={13} />
                    </button>
                  </dd>
                </>
              )}

              <dt style={{ color: "var(--muted)" }}>创建时间</dt>
              <dd className="m-0 tabular-nums" style={{ color: "var(--text)" }}>
                {formatTimestamp(task.createdAt)}
              </dd>

              {task.completedAt !== null && (
                <>
                  <dt style={{ color: "var(--muted)" }}>完成时间</dt>
                  <dd className="m-0 tabular-nums" style={{ color: "var(--text)" }}>
                    {formatTimestamp(task.completedAt)}
                  </dd>
                </>
              )}
            </dl>
          </section>

          <HashVerifyPanel task={task} done={done} />
        </div>

        <div
          className="flex shrink-0 flex-wrap items-center gap-2 px-4 py-3"
          style={{ borderTop: "1px solid var(--line)", background: "var(--panel)" }}
        >
          {!task.trashed && (
            <>
              {(downloading || task.status === "queued") && (
                <button
                  type="button"
                  onClick={() => void run(api.pauseTask(task.id))}
                  className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium hover:bg-[var(--panel-hover)]"
                  style={{ border: "1px solid var(--line)", background: "var(--panel)", color: "var(--text)" }}
                >
                  <Pause size={14} aria-hidden />
                  暂停
                </button>
              )}
              {(task.status === "paused" || task.status === "error") && (
                <button
                  type="button"
                  onClick={() => void run(api.resumeTask(task.id))}
                  className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border-0 bg-[var(--brand)] px-3 py-1.5 text-xs font-medium text-white hover:bg-[var(--brand-hover)]"
                >
                  <Play size={14} aria-hidden />
                  {task.status === "error" ? "重试" : "继续"}
                </button>
              )}
              {seeding && (
                <button
                  type="button"
                  onClick={() => void run(api.pauseTask(task.id))}
                  className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium hover:bg-[var(--panel-hover)]"
                  style={{ border: "1px solid var(--line)", background: "var(--panel)", color: "var(--text)" }}
                >
                  <Square size={13} aria-hidden />
                  停止做种
                </button>
              )}
              {done && (
                <button
                  type="button"
                  onClick={() => void run(api.openTaskFile(task.id))}
                  className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium hover:bg-[var(--panel-hover)]"
                  style={{ border: "1px solid var(--line)", background: "var(--panel)", color: "var(--text)" }}
                >
                  <FileIcon size={14} aria-hidden />
                  打开文件
                </button>
              )}
            </>
          )}

          <button
            type="button"
            onClick={() => void run(api.revealTaskFile(task.id))}
            className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium hover:bg-[var(--panel-hover)]"
            style={{ border: "1px solid var(--line)", background: "var(--panel)", color: "var(--text)" }}
          >
            <FolderOpen size={14} aria-hidden />
            打开目录
          </button>

          {!task.trashed && (
            <button
              type="button"
              onClick={() => {
                void run(api.removeTask(task.id, false));
                onClose();
              }}
              className="ml-auto inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium hover:bg-[var(--panel-hover)]"
              style={{ border: "1px solid var(--line)", background: "var(--panel)", color: "var(--danger)" }}
            >
              <Trash2 size={14} aria-hidden />
              删除
            </button>
          )}
        </div>
      </aside>
    </div>
  );
}

export function TaskDetailDrawer() {
  const detailTaskId = useTasks((s) => s.detailTaskId);
  const task = useTasks((s) => (s.detailTaskId !== null ? s.tasks[s.detailTaskId] : undefined));
  const setDetailTaskId = useTasks((s) => s.setDetailTaskId);
  const handleClose = useCallback(() => setDetailTaskId(null), [setDetailTaskId]);

  if (detailTaskId === null || !task) return null;

  return <DrawerContent key={task.id} task={task} onClose={handleClose} />;
}
