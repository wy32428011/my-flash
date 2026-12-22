import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import {
  Check,
  Copy,
  Download,
  Eye,
  EyeOff,
  FolderOpen,
  Gauge,
  Loader2,
  Monitor,
  Moon,
  PlugZap,
  RefreshCw,
  Sliders,
  Sparkles,
  Sun,
  Wrench,
} from "lucide-react";
import {
  api,
  errorText,
  type AfterCompleteMode,
  type Settings,
  type ThemeMode,
  type ToolStatus,
} from "../../lib/api";
import { applyTheme, useTasks } from "../../stores/tasks";
import { percent } from "../../lib/format";
import { useUpdater, type UpdaterStatus } from "../../stores/updater";
import { toast } from "../../components/toast";

const inputStyle = {
  background: "var(--bg)",
  border: "1px solid var(--line)",
  color: "var(--text)",
} as const;

const HF_MIRROR_PRESETS = [
  { label: "官方默认", value: "" },
  { label: "hf-mirror.com", value: "https://hf-mirror.com" },
] as const;

const THEME_OPTIONS: { value: ThemeMode; label: string; icon: typeof Monitor }[] = [
  { value: "system", label: "跟随系统", icon: Monitor },
  { value: "light", label: "亮色", icon: Sun },
  { value: "dark", label: "暗色", icon: Moon },
];

const AFTER_COMPLETE_OPTIONS: { value: AfterCompleteMode; label: string }[] = [
  { value: "none", label: "无操作" },
  { value: "open_folder", label: "打开所在目录" },
];

function settingsEqual(a: Settings | null, b: Settings | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (Object.keys(a) as (keyof Settings)[]).every((k) => a[k] === b[k]);
}

function assignField<K extends keyof Settings>(obj: Settings, key: K, value: Settings[K]) {
  obj[key] = value;
}

function SectionCard({
  icon: Icon,
  title,
  description,
  children,
}: {
  icon: typeof Gauge;
  title: string;
  description?: string;
  children: React.ReactNode;
}) {
  return (
    <section
      className="rounded-xl p-5"
      style={{ background: "var(--panel)", border: "1px solid var(--line)" }}
    >
      <div className="mb-3 flex items-start gap-2.5 pb-3" style={{ borderBottom: "1px solid var(--line)" }}>
        <div
          className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg"
          style={{ background: "var(--brand-soft)", color: "var(--brand)" }}
        >
          <Icon size={17} aria-hidden />
        </div>
        <div className="min-w-0">
          <h2 className="m-0 text-sm font-semibold">{title}</h2>
          {description && (
            <p className="m-0 mt-0.5 text-xs" style={{ color: "var(--muted)" }}>
              {description}
            </p>
          )}
        </div>
      </div>
      <div className="divide-y divide-[var(--line)]">{children}</div>
    </section>
  );
}

function Field({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: React.ReactNode;
}) {
  return (
    <div
      className="grid items-center gap-3 py-3 first:pt-1 last:pb-0 sm:grid-cols-[190px_1fr]"
    >
      <div>
        <div className="text-[13px] font-medium">{label}</div>
        {hint && (
          <div className="mt-0.5 text-xs leading-relaxed" style={{ color: "var(--muted)" }}>
            {hint}
          </div>
        )}
      </div>
      <div className="min-w-0">{children}</div>
    </div>
  );
}

function Switch({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <label className="relative inline-flex cursor-pointer items-center">
      <input
        type="checkbox"
        role="switch"
        aria-label={label}
        checked={checked}
        disabled={disabled}
        onChange={(e) => onChange(e.target.checked)}
        className="peer sr-only"
      />
      <span
        className={`relative h-5 w-9 rounded-full transition-colors peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-[var(--brand)] peer-disabled:opacity-50 ${
          checked ? "bg-[var(--brand)]" : "bg-[var(--line)]"
        }`}
      >
        <span
          className={`absolute left-0.5 top-0.5 h-4 w-4 rounded-full bg-white shadow-xs transition-transform ${
            checked ? "translate-x-4" : "translate-x-0"
          }`}
        />
      </span>
      <span className="ml-2 text-xs" style={{ color: "var(--muted)" }}>
        {checked ? "已开启" : "已关闭"}
      </span>
    </label>
  );
}

function ToolRow({
  name,
  path,
  version,
  loading,
}: {
  name: string;
  path: string | null;
  version: string | null;
  loading: boolean;
}) {
  return (
    <div
      className="flex flex-wrap items-center gap-2 rounded-lg px-3 py-2 text-xs"
      style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
    >
      <span className="font-semibold">{name}</span>
      {loading ? (
        <span className="flex items-center gap-1" style={{ color: "var(--muted)" }}>
          <Loader2 size={12} className="animate-spin" aria-hidden /> 检测中…
        </span>
      ) : path ? (
        <>
          <span
            className="rounded-full px-2 py-0.5 font-medium"
            style={{ background: "var(--panel)", border: "1px solid var(--line)", color: "var(--ok)" }}
          >
            已就绪
          </span>
          {version && (
            <span className="tabular-nums font-medium" style={{ color: "var(--text)" }}>
              {version}
            </span>
          )}
          <span className="min-w-0 break-all font-mono text-[11px]" style={{ color: "var(--muted)" }}>
            {path}
          </span>
        </>
      ) : (
        <span
          className="rounded-full px-2 py-0.5 font-medium"
          style={{ background: "var(--warn-soft)", color: "var(--warn)" }}
        >
          未检测到
        </span>
      )}
    </div>
  );
}

export function SettingsPage() {
  const saved = useTasks((s) => s.settings);
  const setSettings = useTasks((s) => s.setSettings);
  const [form, setForm] = useState<{ settings: Settings; portInput: string } | null>(
    saved ? { settings: saved, portInput: String(saved.bridgePort) } : null,
  );
  const prevSavedRef = useRef<Settings | null>(saved);
  const [autostart, setAutostart] = useState(false);
  const [busy, setBusy] = useState(false);

  const [showToken, setShowToken] = useState(false);
  const [copied, setCopied] = useState(false);
  const [regenBusy, setRegenBusy] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  const [tools, setTools] = useState<ToolStatus | null>(null);
  const [toolsLoading, setToolsLoading] = useState(true);
  const [toolsError, setToolsError] = useState<string | null>(null);
  const [installBusy, setInstallBusy] = useState(false);
  const [installMsg, setInstallMsg] = useState<{ ok: boolean; text: string } | null>(null);

  // 合并外部设置更新（如侧边栏切主题、状态栏快速限速），不覆盖用户未保存的其余草稿字段
  useEffect(() => {
    if (!saved) return;
    const prev = prevSavedRef.current;
    prevSavedRef.current = saved;
    setForm((curr) => {
      if (!curr || !prev) {
        return { settings: saved, portInput: String(saved.bridgePort) };
      }
      const next: Settings = { ...curr.settings };
      let portChanged = false;
      (Object.keys(saved) as (keyof Settings)[]).forEach((k) => {
        if (saved[k] !== prev[k] && curr.settings[k] === prev[k]) {
          assignField(next, k, saved[k]);
          if (k === "bridgePort" && curr.portInput.trim() === String(prev.bridgePort)) {
            portChanged = true;
          }
        }
      });
      return {
        settings: next,
        portInput: portChanged ? String(saved.bridgePort) : curr.portInput,
      };
    });
  }, [saved]);

  // 离开设置页时回退未保存的主题预览
  useEffect(() => {
    return () => {
      applyTheme(useTasks.getState().settings?.theme ?? "system");
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
    };
  }, []);

  useEffect(() => {
    isEnabled()
      .then(setAutostart)
      .catch(() => undefined);
  }, []);

  const refreshTools = async (isCancelled?: () => boolean) => {
    setToolsLoading(true);
    setToolsError(null);
    try {
      const status = await api.getToolStatus();
      if (!isCancelled?.()) setTools(status);
    } catch (e) {
      if (!isCancelled?.()) setToolsError(errorText(e));
    } finally {
      if (!isCancelled?.()) setToolsLoading(false);
    }
  };

  useEffect(() => {
    let cancelled = false;
    void refreshTools(() => cancelled);
    return () => {
      cancelled = true;
    };
  }, []);

  if (!form) return null;
  const draft = form.settings;
  const portInput = form.portInput;

  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => {
    setForm((curr) => (curr ? { ...curr, settings: { ...curr.settings, [k]: v } } : curr));
  };

  const num = (v: string, min: number, max: number) =>
    Math.min(max, Math.max(min, Math.floor(Number(v) || 0)));

  const portTrimmed = portInput.trim();
  const portValid =
    /^\d+$/.test(portTrimmed) && Number(portTrimmed) >= 1024 && Number(portTrimmed) <= 65535;
  const dirty =
    !settingsEqual(draft, saved) || (saved !== null && portTrimmed !== String(saved.bridgePort));

  const handlePortChange = (raw: string) => {
    const trimmed = raw.trim();
    const parsed = /^\d+$/.test(trimmed) ? Number(trimmed) : NaN;
    const valid = Number.isInteger(parsed) && parsed >= 1024 && parsed <= 65535;
    setForm((curr) =>
      curr
        ? {
            portInput: raw,
            settings: valid ? { ...curr.settings, bridgePort: parsed } : curr.settings,
          }
        : curr,
    );
  };

  const browseDirectory = async () => {
    try {
      const d = await open({ directory: true, defaultPath: draft.downloadDir || undefined });
      if (typeof d === "string") set("downloadDir", d);
    } catch (e) {
      toast(`选择目录失败:${errorText(e)}`);
    }
  };

  const browseExecutable = async (field: "ytdlpPath" | "ffmpegPath", label: string) => {
    try {
      const picked = await open({
        directory: false,
        multiple: false,
        defaultPath: draft[field] || undefined,
      });
      if (typeof picked === "string") set(field, picked);
    } catch (e) {
      toast(`选择 ${label} 路径失败:${errorText(e)}`);
    }
  };

  const save = async () => {
    if (!portValid) {
      toast("扩展桥接端口必须在 1024–65535 之间");
      return;
    }
    const payload: Settings = { ...draft, bridgePort: Number(portTrimmed) };
    setBusy(true);
    try {
      const updated = await api.saveSettings(payload);
      prevSavedRef.current = updated;
      setSettings(updated);
      setForm({ settings: updated, portInput: String(updated.bridgePort) });
      applyTheme(updated.theme);
      toast("设置已保存");
    } catch (e) {
      toast(`保存失败:${errorText(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const reset = () => {
    if (!saved) return;
    setForm({ settings: saved, portInput: String(saved.bridgePort) });
    applyTheme(saved.theme);
  };

  const toggleAutostart = async (on: boolean) => {
    try {
      if (on) await enable();
      else await disable();
      setAutostart(on);
    } catch (e) {
      toast(`设置开机自启失败:${errorText(e)}`);
    }
  };

  const copyToken = async () => {
    if (!draft.bridgeToken) {
      toast("当前暂无访问令牌");
      return;
    }
    try {
      await navigator.clipboard.writeText(draft.bridgeToken);
      setCopied(true);
      toast("已复制访问令牌");
      if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopied(false), 1800);
    } catch (e) {
      toast(`复制失败:${errorText(e)}`);
    }
  };

  const regenerateToken = async () => {
    setRegenBusy(true);
    try {
      const token = await api.regenerateBridgeToken();
      const latestSaved = useTasks.getState().settings;
      if (latestSaved) {
        const nextSaved: Settings = { ...latestSaved, bridgeToken: token };
        prevSavedRef.current = nextSaved;
        setSettings(nextSaved);
      }
      setForm((curr) =>
        curr ? { ...curr, settings: { ...curr.settings, bridgeToken: token } } : curr,
      );
      toast("已重新生成访问令牌，请在浏览器扩展中同步更新");
    } catch (e) {
      toast(`重新生成令牌失败:${errorText(e)}`);
    } finally {
      setRegenBusy(false);
    }
  };

  const handleInstallYtdlp = async () => {
    setInstallBusy(true);
    setInstallMsg(null);
    try {
      const status = await api.installYtdlp();
      setTools(status);
      setInstallMsg({
        ok: true,
        text: `yt-dlp 内核已更新${status.ytdlpVersion ? `（${status.ytdlpVersion}）` : ""}`,
      });
      toast("yt-dlp 内核已就绪");
    } catch (e) {
      const msg = errorText(e);
      setInstallMsg({ ok: false, text: `下载/更新失败:${msg}` });
      toast(`更新 yt-dlp 失败:${msg}`);
    } finally {
      setInstallBusy(false);
    }
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col overflow-y-auto" style={{ background: "var(--bg)" }}>
      <div className="mx-auto flex w-full max-w-3xl flex-col gap-4 px-6 pb-8 pt-6">
        <header>
          <h1 className="m-0 text-lg font-semibold">设置</h1>
          <p className="m-0 mt-1 text-xs" style={{ color: "var(--muted)" }}>
            配置下载引擎、AI 大模型镜像、浏览器扩展桥接、视频解析内核与界面偏好。
          </p>
        </header>

        <SectionCard icon={Gauge} title="下载引擎" description="并发调度、连接数、限速与代理网络设置">
          <Field label="默认下载目录">
            <div className="flex gap-2">
              <input
                value={draft.downloadDir}
                onChange={(e) => set("downloadDir", e.target.value)}
                aria-label="默认下载目录"
                className="min-w-0 flex-1 rounded-lg px-2.5 py-1.5 text-[13px]"
                style={inputStyle}
              />
              <button
                type="button"
                className="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-[13px] transition-colors hover:bg-[var(--panel-hover)]"
                style={inputStyle}
                onClick={() => void browseDirectory()}
              >
                <FolderOpen size={14} aria-hidden />
                浏览
              </button>
            </div>
          </Field>

          <Field label="同时下载任务数" hint="1–10">
            <input
              type="number"
              min={1}
              max={10}
              value={draft.maxConcurrent}
              onChange={(e) => set("maxConcurrent", num(e.target.value, 1, 10))}
              aria-label="同时下载任务数"
              className="w-24 rounded-lg px-2.5 py-1.5 text-[13px] tabular-nums"
              style={inputStyle}
            />
          </Field>

          <Field label="单任务连接数" hint="1–64，新任务默认值">
            <input
              type="number"
              min={1}
              max={64}
              value={draft.connections}
              onChange={(e) => set("connections", num(e.target.value, 1, 64))}
              aria-label="单任务连接数"
              className="w-24 rounded-lg px-2.5 py-1.5 text-[13px] tabular-nums"
              style={inputStyle}
            />
          </Field>

          <Field label="全局限速" hint="KB/s，0 表示不限速">
            <input
              type="number"
              min={0}
              value={draft.speedLimitKb}
              onChange={(e) => set("speedLimitKb", num(e.target.value, 0, 10_000_000))}
              aria-label="全局限速"
              className="w-32 rounded-lg px-2.5 py-1.5 text-[13px] tabular-nums"
              style={inputStyle}
            />
          </Field>

          <Field
            label="代理"
            hint="默认 http://127.0.0.1:7890，HTTP 下载均经此代理；留空则使用系统代理。BT 仅支持 SOCKS5 代理（socks5://），填写 HTTP 代理时 BT 将直连（修改代理后需重启应用生效）"
          >
            <input
              value={draft.proxy}
              onChange={(e) => set("proxy", e.target.value)}
              placeholder="http://127.0.0.1:7890"
              aria-label="代理"
              className="w-full rounded-lg px-2.5 py-1.5 text-[13px]"
              style={inputStyle}
            />
          </Field>
        </SectionCard>

        <SectionCard icon={Sparkles} title="分类与 AI 大模型" description="自动归档目录与 HuggingFace 镜像加速">
          <Field label="自动按分类归档" hint="根据文件类型自动归入 视频 / 压缩包 / AI 模型 等子目录">
            <Switch
              label="自动按分类归档"
              checked={draft.autoCategorize}
              onChange={(v) => set("autoCategorize", v)}
            />
          </Field>

          <Field label="HuggingFace 镜像地址" hint="留空表示使用官方 huggingface.co；可切换镜像站点加速模型下载">
            <div className="flex flex-col gap-2">
              <input
                value={draft.hfMirror}
                onChange={(e) => set("hfMirror", e.target.value)}
                placeholder="https://hf-mirror.com"
                aria-label="HuggingFace 镜像地址"
                className="w-full rounded-lg px-2.5 py-1.5 text-[13px]"
                style={inputStyle}
              />
              <div className="flex flex-wrap gap-2">
                {HF_MIRROR_PRESETS.map((preset) => {
                  const active = draft.hfMirror.trim() === preset.value;
                  return (
                    <button
                      key={preset.label}
                      type="button"
                      onClick={() => set("hfMirror", preset.value)}
                      aria-pressed={active}
                      className={`cursor-pointer rounded-md px-2.5 py-1 text-xs transition-colors ${
                        active
                          ? "border border-[var(--brand)] bg-[var(--brand-soft)] font-medium text-[var(--brand)]"
                          : "border border-[var(--line)] bg-[var(--bg)] text-[var(--text)] hover:bg-[var(--panel-hover)]"
                      }`}
                    >
                      {preset.label}
                    </button>
                  );
                })}
              </div>
            </div>
          </Field>
        </SectionCard>

        <SectionCard
          icon={PlugZap}
          title="浏览器扩展桥接"
          description="仅监听本地回环 127.0.0.1，通过随机访问令牌保护本地接口安全"
        >
          <Field label="启用扩展桥接" hint="修改开关或端口后需保存生效（如端口变更可能需要重启应用）">
            <Switch
              label="启用扩展桥接"
              checked={draft.bridgeEnabled}
              onChange={(v) => set("bridgeEnabled", v)}
            />
          </Field>

          <Field label="监听端口" hint="1024–65535，默认 16800">
            <div className="flex flex-col gap-1">
              <input
                type="number"
                min={1024}
                max={65535}
                value={portInput}
                onChange={(e) => handlePortChange(e.target.value)}
                aria-label="监听端口"
                aria-invalid={!portValid}
                className="w-28 rounded-lg px-2.5 py-1.5 text-[13px] tabular-nums"
                style={{
                  ...inputStyle,
                  borderColor: portValid ? "var(--line)" : "var(--danger)",
                }}
              />
              {!portValid && (
                <span className="text-xs" style={{ color: "var(--danger)" }}>
                  请输入 1024–65535 之间的整数端口
                </span>
              )}
            </div>
          </Field>

          <Field label="访问令牌" hint="浏览器扩展与主程序通信的 Bearer 校验令牌，切勿泄露给网页">
            <div className="flex flex-wrap items-center gap-2">
              <input
                type={showToken ? "text" : "password"}
                readOnly
                value={draft.bridgeToken}
                aria-label="访问令牌"
                className="min-w-0 flex-1 rounded-lg px-2.5 py-1.5 font-mono text-xs"
                style={inputStyle}
              />
              <button
                type="button"
                aria-label={showToken ? "隐藏令牌" : "显示令牌"}
                aria-pressed={showToken}
                title={showToken ? "隐藏令牌" : "显示令牌"}
                onClick={() => setShowToken((v) => !v)}
                className="icon-btn border border-[var(--line)]"
              >
                {showToken ? <EyeOff size={15} aria-hidden /> : <Eye size={15} aria-hidden />}
              </button>
              <button
                type="button"
                aria-label="复制访问令牌"
                onClick={() => void copyToken()}
                className="flex cursor-pointer items-center gap-1 rounded-lg px-2.5 py-1.5 text-xs transition-colors hover:bg-[var(--panel-hover)]"
                style={inputStyle}
              >
                {copied ? <Check size={13} aria-hidden style={{ color: "var(--ok)" }} /> : <Copy size={13} aria-hidden />}
                {copied ? "已复制" : "复制"}
              </button>
              <button
                type="button"
                disabled={regenBusy}
                onClick={() => void regenerateToken()}
                className="flex cursor-pointer items-center gap-1 rounded-lg px-2.5 py-1.5 text-xs transition-colors hover:bg-[var(--panel-hover)] disabled:opacity-50"
                style={inputStyle}
              >
                <RefreshCw size={13} aria-hidden className={regenBusy ? "animate-spin" : undefined} />
                重新生成
              </button>
            </div>
          </Field>

          <Field label="配对说明">
            <p className="m-0 text-xs leading-relaxed" style={{ color: "var(--muted)" }}>
              在 Chrome / Edge 打开扩展管理页面并开启“开发者模式”，点击“加载已解压的扩展程序”选择本项目的{" "}
              <code className="rounded px-1 py-0.5 font-mono text-[11px]" style={{ background: "var(--bg)", color: "var(--text)" }}>
                extension/
              </code>{" "}
              目录；随后在扩展选项页填入上述端口与访问令牌即可自动接管下载与嗅探流媒体。
            </p>
          </Field>
        </SectionCard>

        <SectionCard
          icon={Wrench}
          title="视频解析内核"
          description="用于在线视频页解析与音视频流合并（yt-dlp / ffmpeg）"
        >
          <div className="flex flex-col gap-2 py-3 first:pt-1">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[13px] font-medium">检测状态</span>
              <button
                type="button"
                disabled={toolsLoading || installBusy}
                onClick={() => void refreshTools()}
                className="flex cursor-pointer items-center gap-1 rounded-md px-2 py-1 text-xs transition-colors hover:bg-[var(--panel-hover)] disabled:opacity-50"
                style={inputStyle}
              >
                <RefreshCw size={12} aria-hidden className={toolsLoading ? "animate-spin" : undefined} />
                重新检测
              </button>
            </div>
            {toolsError ? (
              <div className="rounded-lg px-3 py-2 text-xs" style={{ background: "var(--warn-soft)", color: "var(--warn)" }}>
                检测工具状态失败:{toolsError}
              </div>
            ) : (
              <div className="flex flex-col gap-2">
                <ToolRow
                  name="yt-dlp"
                  path={tools?.ytdlpPath ?? null}
                  version={tools?.ytdlpVersion ?? null}
                  loading={toolsLoading}
                />
                <ToolRow
                  name="ffmpeg"
                  path={tools?.ffmpegPath ?? null}
                  version={tools?.ffmpegVersion ?? null}
                  loading={toolsLoading}
                />
              </div>
            )}
          </div>

          <Field label="自定义 yt-dlp 路径" hint="留空则自动探测系统 PATH 或内置安装目录">
            <div className="flex gap-2">
              <input
                value={draft.ytdlpPath}
                onChange={(e) => set("ytdlpPath", e.target.value)}
                placeholder="自动检测"
                aria-label="自定义 yt-dlp 路径"
                className="min-w-0 flex-1 rounded-lg px-2.5 py-1.5 font-mono text-xs"
                style={inputStyle}
              />
              <button
                type="button"
                className="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-[13px] transition-colors hover:bg-[var(--panel-hover)]"
                style={inputStyle}
                onClick={() => void browseExecutable("ytdlpPath", "yt-dlp")}
              >
                <FolderOpen size={14} aria-hidden />
                浏览
              </button>
            </div>
          </Field>

          <Field label="自定义 ffmpeg 路径" hint="留空则自动探测系统 PATH">
            <div className="flex gap-2">
              <input
                value={draft.ffmpegPath}
                onChange={(e) => set("ffmpegPath", e.target.value)}
                placeholder="自动检测"
                aria-label="自定义 ffmpeg 路径"
                className="min-w-0 flex-1 rounded-lg px-2.5 py-1.5 font-mono text-xs"
                style={inputStyle}
              />
              <button
                type="button"
                className="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-[13px] transition-colors hover:bg-[var(--panel-hover)]"
                style={inputStyle}
                onClick={() => void browseExecutable("ffmpegPath", "ffmpeg")}
              >
                <FolderOpen size={14} aria-hidden />
                浏览
              </button>
            </div>
          </Field>

          <Field label="管理 yt-dlp 内核" hint="从官方源下载或更新 yt-dlp 到应用数据目录">
            <div className="flex flex-col gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  disabled={installBusy}
                  onClick={() => void handleInstallYtdlp()}
                  className="flex cursor-pointer items-center gap-1.5 rounded-lg border-0 px-3.5 py-1.5 text-[13px] font-medium text-white disabled:opacity-50"
                  style={{ background: "var(--brand)" }}
                >
                  {installBusy ? (
                    <Loader2 size={14} className="animate-spin" aria-hidden />
                  ) : (
                    <Download size={14} aria-hidden />
                  )}
                  {installBusy ? "正在下载/更新…" : "一键下载/更新 yt-dlp 内核"}
                </button>
              </div>
              {installMsg && (
                <div
                  className="text-xs"
                  role={installMsg.ok ? "status" : "alert"}
                  style={{ color: installMsg.ok ? "var(--ok)" : "var(--danger)" }}
                >
                  {installMsg.text}
                </div>
              )}
            </div>
          </Field>
        </SectionCard>

        <SectionCard icon={Sliders} title="常规与外观" description="界面主题、完成动作、托盘与开机行为">
          <Field label="外观主题" hint="切换后即时预览，点击下方“保存”永久生效">
            <div role="group" aria-label="外观主题" className="inline-flex gap-1.5 rounded-lg p-1" style={{ background: "var(--bg)", border: "1px solid var(--line)" }}>
              {THEME_OPTIONS.map(({ value, label, icon: Icon }) => {
                const active = draft.theme === value;
                return (
                  <button
                    key={value}
                    type="button"
                    aria-pressed={active}
                    onClick={() => {
                      set("theme", value);
                      applyTheme(value);
                    }}
                    className={`flex cursor-pointer items-center gap-1.5 rounded-md border-0 px-3 py-1 text-xs transition-colors ${
                      active
                        ? "bg-[var(--panel)] font-semibold text-[var(--brand)] shadow-xs"
                        : "bg-transparent text-[var(--muted)] hover:text-[var(--text)]"
                    }`}
                  >
                    <Icon size={13} aria-hidden />
                    {label}
                  </button>
                );
              })}
            </div>
          </Field>

          <Field label="下载完成后动作" hint="出于安全考虑，下载完成后不会自动执行任何文件">
            <select
              aria-label="下载完成后动作"
              value={draft.afterComplete}
              onChange={(e) => set("afterComplete", e.target.value as AfterCompleteMode)}
              className="rounded-lg px-2.5 py-1.5 text-[13px]"
              style={inputStyle}
            >
              {AFTER_COMPLETE_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </Field>

          <Field label="完成后继续做种" hint="BT 任务下载完成后继续上传；暂停即停止做种">
            <Switch
              label="完成后继续做种"
              checked={draft.seedAfterComplete}
              onChange={(v) => set("seedAfterComplete", v)}
            />
          </Field>

          <Field label="监听剪贴板" hint="复制下载链接时自动弹出新建任务">
            <Switch
              label="监听剪贴板"
              checked={draft.clipboardWatch}
              onChange={(v) => set("clipboardWatch", v)}
            />
          </Field>

          <Field label="关闭窗口时最小化到托盘">
            <Switch
              label="关闭窗口时最小化到托盘"
              checked={draft.closeToTray}
              onChange={(v) => set("closeToTray", v)}
            />
          </Field>

          <Field label="开机自启">
            <Switch
              label="开机自启"
              checked={autostart}
              onChange={(v) => void toggleAutostart(v)}
            />
          </Field>

          <Field label="启动时自动检查更新" hint="启动应用后自动检测 GitHub 上是否有新版本">
            <Switch
              label="启动时自动检查更新"
              checked={draft.autoCheckUpdate}
              onChange={(v) => set("autoCheckUpdate", v)}
            />
          </Field>
        </SectionCard>

        <UpdateSectionCard />
      </div>

      <div
        className="sticky bottom-0 z-20 flex shrink-0 items-center justify-between gap-3 px-6 py-3"
        style={{ background: "var(--panel)", borderTop: "1px solid var(--line)" }}
      >
        <div className="flex items-center gap-2 text-xs" style={{ color: dirty ? "var(--warn)" : "var(--muted)" }}>
          <span
            aria-hidden
            className="h-2 w-2 rounded-full"
            style={{ background: dirty ? "var(--warn)" : "var(--ok)" }}
          />
          <span>{dirty ? "有未保存的更改" : "所有设置已保存"}</span>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            className="cursor-pointer rounded-lg px-4 py-1.5 text-[13px] transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
            style={inputStyle}
            onClick={reset}
            disabled={!dirty || busy}
          >
            还原
          </button>
          <button
            type="button"
            className="flex cursor-pointer items-center gap-1.5 rounded-lg border-0 px-5 py-1.5 text-[13px] font-medium text-white disabled:cursor-default disabled:opacity-50"
            style={{ background: "var(--brand)" }}
            onClick={() => void save()}
            disabled={!dirty || !portValid || busy}
          >
            {busy && <Loader2 size={14} className="animate-spin" aria-hidden />}
            保存
          </button>
        </div>
      </div>
    </div>
  );
}

function UpdateSectionCard() {
  const currentVersion = useUpdater((s) => s.currentVersion);
  const status = useUpdater((s) => s.status);
  const checkResult = useUpdater((s) => s.checkResult);
  const progress = useUpdater((s) => s.progress);
  const error = useUpdater((s) => s.error);
  const checkUpdate = useUpdater((s) => s.checkUpdate);
  const openDialog = useUpdater((s) => s.openDialog);

  const busy = (["checking", "downloading", "verifying", "installing"] as UpdaterStatus[]).includes(status);
  const hasUpdate = checkResult?.hasUpdate ?? false;
  const pct = progress?.total ? Math.round(percent(progress.downloaded, progress.total)) : null;

  let statusText = "尚未检查更新";
  if (status === "checking") statusText = "正在检查更新…";
  else if (status === "up-to-date") statusText = `当前已是最新版本 v${checkResult?.currentVersion || currentVersion}`;
  else if (status === "available" && checkResult) statusText = `发现新版本 v${checkResult.latestVersion}`;
  else if (status === "downloading") statusText = pct !== null ? `正在下载更新 ${pct}%` : "正在下载更新…";
  else if (status === "verifying") statusText = "正在校验安装包…";
  else if (status === "ready" && checkResult) statusText = `v${checkResult.latestVersion} 已就绪，可立即安装`;
  else if (status === "installing") statusText = "正在启动安装程序…";
  else if (status === "error") statusText = `检查/更新失败：${error ?? "未知错误"}`;

  const openLabel =
    status === "ready" ? "立即更新" : status === "downloading" || status === "verifying" ? "查看进度" : "查看更新";

  return (
    <SectionCard icon={RefreshCw} title="软件更新" description="检测 GitHub Releases 最新版本并下载安装">
      <div className="flex flex-wrap items-center gap-3 py-1">
        <div className="min-w-0 flex-1">
          <div className="font-medium tabular-nums">当前版本：{currentVersion ? `v${currentVersion}` : "-"}</div>
          <div className="mt-0.5 text-xs" style={{ color: status === "error" ? "var(--danger)" : "var(--muted)" }}>
            {statusText}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            className="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-[13px] transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
            style={inputStyle}
            onClick={() => void checkUpdate(false)}
            disabled={busy}
          >
            <RefreshCw size={14} className={status === "checking" ? "animate-spin" : undefined} aria-hidden />
            检查更新
          </button>
          {hasUpdate && (
            <button
              type="button"
              className="cursor-pointer rounded-lg border-0 px-3.5 py-1.5 text-[13px] font-medium text-white"
              style={{ background: "var(--brand)" }}
              onClick={openDialog}
            >
              {openLabel}
            </button>
          )}
        </div>
      </div>
    </SectionCard>
  );
}
