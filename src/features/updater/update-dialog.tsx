import { useEffect, useRef, type ReactNode } from "react";
import { AlertCircle, ArrowUpCircle, CheckCircle2, ExternalLink, Loader2, ShieldCheck, X } from "lucide-react";
import { api, errorText } from "../../lib/api";
import { formatBytes, formatEta, formatSpeed, percent } from "../../lib/format";
import { useUpdater } from "../../stores/updater";
import { toast } from "../../components/toast";

const secondaryBtnStyle = { background: "var(--bg)", border: "1px solid var(--line)", color: "var(--text)" } as const;

function formatDate(iso: string | null): string | null {
  if (!iso) return null;
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return null;
  return new Intl.DateTimeFormat("zh-CN", { year: "numeric", month: "long", day: "numeric" }).format(d);
}

/** 渲染行内 `code` 片段,全部使用纯 React 元素,避免 HTML 注入。 */
function renderInline(text: string): ReactNode[] {
  const parts: ReactNode[] = [];
  const re = /`([^`]+)`/g;
  let last = 0;
  let match: RegExpExecArray | null;
  let idx = 0;
  while ((match = re.exec(text)) !== null) {
    if (match.index > last) parts.push(text.slice(last, match.index));
    parts.push(
      <code key={idx++} className="rounded px-1 py-0.5 font-mono text-xs" style={{ background: "var(--panel)", border: "1px solid var(--line)" }}>
        {match[1]}
      </code>,
    );
    last = re.lastIndex;
  }
  if (last < text.length) parts.push(text.slice(last));
  return parts;
}

/** 安全的轻量 Markdown 渲染(标题、无序列表、行内代码)。 */
function ReleaseNotes({ notes }: { notes: string }) {
  const trimmed = notes.trim();
  if (!trimmed) {
    return (
      <p className="m-0 text-xs" style={{ color: "var(--muted)" }}>
        暂无更新说明
      </p>
    );
  }

  const blocks: ReactNode[] = [];
  let listItems: string[] = [];
  let key = 0;

  const flushList = () => {
    if (listItems.length === 0) return;
    blocks.push(
      <ul key={key++} className="my-1.5 list-disc space-y-1 pl-5 text-xs leading-relaxed">
        {listItems.map((item, i) => (
          <li key={i}>{renderInline(item)}</li>
        ))}
      </ul>,
    );
    listItems = [];
  };

  for (const rawLine of trimmed.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) {
      flushList();
      continue;
    }
    if (line.startsWith("### ")) {
      flushList();
      blocks.push(
        <h4 key={key++} className="mb-1 mt-2 text-xs font-semibold">
          {renderInline(line.slice(4))}
        </h4>,
      );
    } else if (line.startsWith("## ")) {
      flushList();
      blocks.push(
        <h3 key={key++} className="mb-1 mt-2.5 text-sm font-semibold">
          {renderInline(line.slice(3))}
        </h3>,
      );
    } else if (line.startsWith("# ")) {
      flushList();
      blocks.push(
        <h3 key={key++} className="mb-1 mt-2.5 text-sm font-semibold">
          {renderInline(line.slice(2))}
        </h3>,
      );
    } else if (line.startsWith("- ") || line.startsWith("* ")) {
      listItems.push(line.slice(2));
    } else {
      flushList();
      blocks.push(
        <p key={key++} className="my-1 text-xs leading-relaxed">
          {renderInline(line)}
        </p>,
      );
    }
  }
  flushList();

  return <div>{blocks}</div>;
}

export function UpdateDialog() {
  const dialogOpen = useUpdater((s) => s.dialogOpen);
  const currentVersion = useUpdater((s) => s.currentVersion);
  const status = useUpdater((s) => s.status);
  const checkResult = useUpdater((s) => s.checkResult);
  const progress = useUpdater((s) => s.progress);
  const downloaded = useUpdater((s) => s.downloaded);
  const error = useUpdater((s) => s.error);
  const closeDialog = useUpdater((s) => s.closeDialog);
  const dismiss = useUpdater((s) => s.dismiss);
  const checkUpdate = useUpdater((s) => s.checkUpdate);
  const downloadAndInstall = useUpdater((s) => s.downloadAndInstall);
  const cancelDownload = useUpdater((s) => s.cancelDownload);
  const installNow = useUpdater((s) => s.installNow);

  const dialogRef = useRef<HTMLDivElement>(null);
  const installing = status === "installing";
  const downloading = status === "downloading" || status === "verifying";

  useEffect(() => {
    if (!dialogOpen) return;
    setTimeout(() => dialogRef.current?.focus(), 0);
  }, [dialogOpen]);

  useEffect(() => {
    if (!dialogOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !installing) closeDialog();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dialogOpen, installing, closeDialog]);

  if (!dialogOpen) return null;

  const openUrl = (url: string) => {
    void api.openExternalUrl(url).catch((e) => toast(errorText(e)));
  };

  const hasUpdate = checkResult?.hasUpdate ?? false;
  const fromVersion = checkResult?.currentVersion || currentVersion;
  const asset = checkResult?.asset ?? null;
  const publishedDate = formatDate(checkResult?.publishedAt ?? null);
  const showReleaseName =
    checkResult?.releaseName &&
    checkResult.releaseName.trim() !== "" &&
    checkResult.releaseName.trim() !== `v${checkResult.latestVersion}` &&
    checkResult.releaseName.trim() !== checkResult.latestVersion;

  const dlBytes = progress?.downloaded ?? 0;
  const dlTotal = progress?.total ?? asset?.size ?? null;
  const dlSpeed = progress?.speed ?? 0;
  const pct = percent(dlBytes, dlTotal);
  const verifying = status === "verifying" || progress?.stage === "verifying";

  const title = hasUpdate ? "发现新版本" : "软件更新";

  const renderPrimaryAction = () => {
    if (installing) {
      return (
        <button
          disabled
          className="flex cursor-default items-center gap-1.5 rounded-lg border-0 px-4 py-1.5 font-medium text-white opacity-70"
          style={{ background: "var(--brand)" }}
        >
          <Loader2 size={14} className="animate-spin" aria-hidden />
          正在启动安装...
        </button>
      );
    }
    if (downloading) return null;
    if (status === "ready") {
      return (
        <button
          className="cursor-pointer rounded-lg border-0 px-4 py-1.5 font-medium text-white"
          style={{ background: "var(--brand)" }}
          onClick={() => void installNow()}
        >
          立即安装
        </button>
      );
    }
    if (status === "error") {
      const retry = () => {
        if (downloaded) void installNow();
        else if (asset) void downloadAndInstall();
        else void checkUpdate(false);
      };
      return (
        <button className="cursor-pointer rounded-lg border-0 px-4 py-1.5 font-medium text-white" style={{ background: "var(--brand)" }} onClick={retry}>
          重试
        </button>
      );
    }
    if (hasUpdate && asset) {
      return (
        <button
          className="cursor-pointer rounded-lg border-0 px-4 py-1.5 font-medium text-white"
          style={{ background: "var(--brand)" }}
          onClick={() => void downloadAndInstall()}
        >
          立即下载并安装
        </button>
      );
    }
    if (hasUpdate && !asset && checkResult) {
      return (
        <button
          className="flex cursor-pointer items-center gap-1.5 rounded-lg border-0 px-4 py-1.5 font-medium text-white"
          style={{ background: "var(--brand)" }}
          onClick={() => openUrl(checkResult.htmlUrl)}
        >
          <ExternalLink size={14} aria-hidden />
          前往 GitHub 下载
        </button>
      );
    }
    return null;
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center"
      style={{ background: "rgba(0,0,0,.45)" }}
      onMouseDown={(e) => e.target === e.currentTarget && !installing && closeDialog()}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-labelledby="upd-title"
        className="flex max-h-[90vh] max-w-[92vw] flex-col rounded-xl p-5 shadow-2xl focus:outline-none"
        style={{ width: 540, background: "var(--panel)", border: "1px solid var(--line)" }}
      >
        <div className="mb-3 flex items-center gap-2">
          <ArrowUpCircle size={20} style={{ color: "var(--brand)" }} aria-hidden />
          <h2 id="upd-title" className="m-0 text-base font-semibold">
            {title}
          </h2>
          <button className="icon-btn ml-auto" aria-label="关闭" onClick={closeDialog} disabled={installing}>
            <X size={16} />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-auto pr-0.5">
          {checkResult && (
            <>
              <div className="mb-3 flex flex-wrap items-baseline gap-2">
                <span className="font-mono text-sm font-semibold">
                  {fromVersion ? `v${fromVersion} → ` : ""}v{checkResult.latestVersion}
                </span>
                {showReleaseName && (
                  <span className="text-xs font-medium" style={{ color: "var(--muted)" }}>
                    {checkResult.releaseName}
                  </span>
                )}
                {publishedDate && (
                  <span className="ml-auto text-xs" style={{ color: "var(--muted)" }}>
                    发布于 {publishedDate}
                  </span>
                )}
              </div>

              <div className="max-h-60 overflow-auto rounded-lg p-3" style={{ background: "var(--bg)", border: "1px solid var(--line)" }}>
                <ReleaseNotes notes={checkResult.releaseNotes} />
              </div>

              {asset ? (
                <div className="mt-3 flex flex-wrap items-center gap-2 text-xs" style={{ color: "var(--muted)" }}>
                  <span className="truncate font-mono" title={asset.name}>
                    {asset.name}
                  </span>
                  <span>· {formatBytes(asset.size)}</span>
                  {asset.sha256 && (
                    <span
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-medium"
                      style={{ background: "var(--bg)", border: "1px solid var(--ok)", color: "var(--text)" }}
                    >
                      <ShieldCheck size={12} style={{ color: "var(--ok)" }} aria-hidden />
                      SHA-256 校验
                    </span>
                  )}
                </div>
              ) : (
                hasUpdate && (
                  <div className="mt-3 rounded-lg p-3 text-xs" style={{ background: "var(--bg)", border: "1px solid var(--line)", color: "var(--text)" }}>
                    <p className="m-0 mb-2">当前平台暂无可直接下载的安装包，请前往 GitHub Release 页面手动下载安装。</p>
                    <button
                      className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium"
                      style={secondaryBtnStyle}
                      onClick={() => openUrl(checkResult.htmlUrl)}
                    >
                      <ExternalLink size={13} aria-hidden />
                      打开 GitHub Release 页面
                    </button>
                  </div>
                )
              )}
            </>
          )}

          {downloading && (
            <div className="mt-4 rounded-lg p-3" style={{ background: "var(--bg)", border: "1px solid var(--line)" }}>
              <div
                role="progressbar"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={Math.round(pct)}
                aria-label="更新下载进度"
                className="mb-2 h-2 overflow-hidden rounded-full"
                style={{ background: "var(--line)" }}
              >
                <div className="h-full rounded-full transition-all" style={{ width: `${verifying ? 100 : pct}%`, background: "var(--brand)" }} />
              </div>
              <div className="flex items-center gap-2 text-xs" style={{ color: "var(--muted)" }}>
                {verifying ? (
                  <span className="inline-flex items-center gap-1.5" style={{ color: "var(--text)" }}>
                    <Loader2 size={13} className="animate-spin" style={{ color: "var(--brand)" }} aria-hidden />
                    正在校验安装包完整性...
                  </span>
                ) : (
                  <span className="truncate">
                    {dlTotal ? `${pct.toFixed(1)}% · ` : ""}
                    {formatBytes(dlBytes)} / {dlTotal ? formatBytes(dlTotal) : "未知大小"}
                    {` · ${formatSpeed(dlSpeed)} · 剩余 ${dlTotal ? formatEta(Math.max(0, dlTotal - dlBytes), dlSpeed) : "-"}`}
                  </span>
                )}
                <button className="ml-auto shrink-0 cursor-pointer rounded-lg px-2.5 py-1 text-xs" style={secondaryBtnStyle} onClick={() => void cancelDownload()}>
                  取消下载
                </button>
              </div>
            </div>
          )}

          {status === "ready" && (
            <div
              role="status"
              className="mt-4 flex items-center gap-2 rounded-lg p-3 text-xs font-medium"
              style={{ background: "var(--bg)", border: "1px solid var(--ok)", color: "var(--text)" }}
            >
              <CheckCircle2 size={16} style={{ color: "var(--ok)", flexShrink: 0 }} aria-hidden />
              <span>
                安装包已就绪
                {downloaded?.sha256Verified ? " · SHA-256 校验通过" : ""}
              </span>
            </div>
          )}

          {status === "error" && (
            <div
              role="alert"
              className="mt-4 flex items-start gap-2 rounded-lg p-3 text-xs"
              style={{ background: "var(--bg)", border: "1px solid var(--danger)", color: "var(--text)" }}
            >
              <AlertCircle size={16} style={{ color: "var(--danger)", flexShrink: 0, marginTop: 1 }} aria-hidden />
              <span className="min-w-0 break-words">{error ?? "未知错误"}</span>
            </div>
          )}
        </div>

        <div className="mt-4 flex items-center gap-2">
          {checkResult?.htmlUrl && (
            <button
              className="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs"
              style={secondaryBtnStyle}
              onClick={() => openUrl(checkResult.htmlUrl)}
            >
              <ExternalLink size={13} aria-hidden />
              在 GitHub 查看
            </button>
          )}
          <div className="ml-auto flex items-center gap-2">
            {!installing &&
              (downloading ? (
                <button className="cursor-pointer rounded-lg px-4 py-1.5" style={secondaryBtnStyle} onClick={closeDialog}>
                  后台下载
                </button>
              ) : hasUpdate ? (
                <button className="cursor-pointer rounded-lg px-4 py-1.5" style={secondaryBtnStyle} onClick={dismiss}>
                  稍后提醒
                </button>
              ) : (
                <button className="cursor-pointer rounded-lg px-4 py-1.5" style={secondaryBtnStyle} onClick={closeDialog}>
                  关闭
                </button>
              ))}
            {renderPrimaryAction()}
          </div>
        </div>
      </div>
    </div>
  );
}
