import {
  Archive,
  ArrowUpCircle,
  CheckCircle2,
  Cpu,
  Download,
  File,
  FileText,
  Film,
  Image as ImageIcon,
  LayoutGrid,
  Monitor,
  Moon,
  Package,
  Plug,
  PlugZap,
  Settings as Cog,
  Sun,
  Trash2,
  Zap,
  Music,
} from "lucide-react";
import { api, errorText, type Category, type ThemeMode } from "../lib/api";
import { categoryLabel, percent } from "../lib/format";
import { applyTheme, inView, useTasks, type View } from "../stores/tasks";
import { useUpdater } from "../stores/updater";
import { toast } from "./toast";

const NAV_ITEMS: { view: View; label: string; icon: typeof Download }[] = [
  { view: "downloading", label: "正在下载", icon: Download },
  { view: "completed", label: "已完成", icon: CheckCircle2 },
  { view: "trash", label: "回收站", icon: Trash2 },
  { view: "settings", label: "设置", icon: Cog },
];

const CATEGORIES: { value: Category | "all"; icon: typeof LayoutGrid }[] = [
  { value: "all", icon: LayoutGrid },
  { value: "video", icon: Film },
  { value: "audio", icon: Music },
  { value: "archive", icon: Archive },
  { value: "program", icon: Package },
  { value: "document", icon: FileText },
  { value: "model", icon: Cpu },
  { value: "image", icon: ImageIcon },
  { value: "other", icon: File },
];

const THEMES: { value: ThemeMode; label: string; title: string; icon: typeof Monitor }[] = [
  { value: "system", label: "系统", title: "跟随系统主题", icon: Monitor },
  { value: "light", label: "亮色", title: "亮色主题", icon: Sun },
  { value: "dark", label: "暗色", title: "暗色主题", icon: Moon },
];

function ViewCount({ view }: { view: View }) {
  const n = useTasks((s) => {
    let c = 0;
    for (const id of s.order) {
      const t = s.tasks[id];
      if (t && inView(t, view)) c++;
    }
    return c;
  });
  if (view === "settings" || n === 0) return null;
  return (
    <span
      className="ml-auto rounded-full px-2 py-0.5 text-xs font-medium tabular-nums"
      style={{ background: "var(--brand-soft)", color: "var(--brand)" }}
    >
      {n}
    </span>
  );
}

function CategoryCount({ view, category }: { view: View; category: Category | "all" }) {
  const n = useTasks((s) => {
    let c = 0;
    for (const id of s.order) {
      const t = s.tasks[id];
      if (!t || !inView(t, view)) continue;
      if (category === "all" || t.category === category) c++;
    }
    return c;
  });
  if (n === 0) return null;
  return (
    <span className="ml-auto text-xs tabular-nums" style={{ color: "var(--muted)" }}>
      {n}
    </span>
  );
}

export function Sidebar() {
  const current = useTasks((s) => s.view);
  const category = useTasks((s) => s.category);
  const setView = useTasks((s) => s.setView);
  const setCategory = useTasks((s) => s.setCategory);
  const settings = useTasks((s) => s.settings);
  const setSettings = useTasks((s) => s.setSettings);

  const countView: View = current === "settings" ? "downloading" : current;
  const theme: ThemeMode = settings?.theme ?? "system";
  const bridgeEnabled = settings?.bridgeEnabled ?? false;
  const bridgePort = settings?.bridgePort ?? 16800;

  const handleTheme = async (next: ThemeMode) => {
    applyTheme(next);
    if (!settings || settings.theme === next) return;
    const prevTheme = settings.theme;
    try {
      const updated = await api.saveSettings({ ...settings, theme: next });
      setSettings(updated);
    } catch (e) {
      applyTheme(prevTheme);
      toast(`保存主题失败:${errorText(e)}`);
    }
  };

  return (
    <nav
      aria-label="主导航"
      className="flex w-52 shrink-0 flex-col p-3"
      style={{ background: "var(--panel)", borderRight: "1px solid var(--line)" }}
    >
      <div
        className="mb-3 flex items-center gap-2 px-2 py-2 text-lg font-bold tracking-tight"
        style={{ color: "var(--brand)" }}
      >
        <Zap size={22} aria-hidden />
        <span>my-flash</span>
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto pr-0.5">
        <div className="flex flex-col gap-1">
          {NAV_ITEMS.map(({ view, label, icon: Icon }) => {
            const active = current === view;
            return (
              <button
                key={view}
                type="button"
                onClick={() => setView(view)}
                aria-current={active ? "page" : undefined}
                className={`flex cursor-pointer items-center gap-2 rounded-lg border-0 px-3 py-2 text-left transition-colors ${
                  active
                    ? "bg-[var(--brand-soft)] font-semibold text-[var(--brand)]"
                    : "bg-transparent text-[var(--text)] hover:bg-[var(--panel-hover)]"
                }`}
              >
                <Icon size={18} aria-hidden />
                <span>{label}</span>
                <ViewCount view={view} />
              </button>
            );
          })}
        </div>

        <div
          className="pt-3"
          style={{ borderTop: "1px solid var(--line)" }}
          role="group"
          aria-label="分类筛选"
        >
          <div
            className="mb-1.5 px-3 text-[11px] font-semibold tracking-wide"
            style={{ color: "var(--muted)" }}
          >
            分类筛选
          </div>
          <div className="flex flex-col gap-0.5">
            {CATEGORIES.map(({ value, icon: Icon }) => {
              const active = current !== "settings" && category === value;
              return (
                <button
                  key={value}
                  type="button"
                  onClick={() => {
                    setCategory(value);
                    if (current === "settings") setView("downloading");
                  }}
                  aria-pressed={active}
                  className={`flex cursor-pointer items-center gap-2 rounded-lg border-0 px-3 py-1.5 text-left text-[13px] transition-colors ${
                    active
                      ? "bg-[var(--brand-soft)] font-semibold text-[var(--brand)]"
                      : "bg-transparent text-[var(--text)] hover:bg-[var(--panel-hover)]"
                  }`}
                >
                  <Icon size={15} aria-hidden className={active ? "" : "opacity-75"} />
                  <span className="truncate">{categoryLabel(value)}</span>
                  <CategoryCount view={countView} category={value} />
                </button>
              );
            })}
          </div>
        </div>
      </div>

      <div
        className="mt-3 flex flex-col gap-2 pt-3"
        style={{ borderTop: "1px solid var(--line)" }}
      >
        <div
          role="group"
          aria-label="外观主题"
          className="grid grid-cols-3 gap-1 rounded-lg p-1"
          style={{ background: "var(--bg)", border: "1px solid var(--line)" }}
        >
          {THEMES.map(({ value, label, title, icon: Icon }) => {
            const active = theme === value;
            return (
              <button
                key={value}
                type="button"
                title={title}
                aria-label={title}
                aria-pressed={active}
                onClick={() => void handleTheme(value)}
                className={`flex cursor-pointer items-center justify-center gap-1 rounded-md border-0 px-1.5 py-1 text-[11px] transition-colors ${
                  active
                    ? "bg-[var(--panel)] font-semibold text-[var(--brand)] shadow-xs"
                    : "bg-transparent text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Icon size={12} aria-hidden />
                <span>{label}</span>
              </button>
            );
          })}
        </div>

        <button
          type="button"
          onClick={() => setView("settings")}
          title={
            bridgeEnabled
              ? `浏览器扩展桥接已开启，监听 127.0.0.1:${bridgePort}（点击前往设置）`
              : "浏览器扩展桥接已关闭（点击前往设置）"
          }
          className="flex cursor-pointer items-center gap-2 rounded-lg border-0 bg-transparent px-2.5 py-1.5 text-left text-xs transition-colors hover:bg-[var(--panel-hover)]"
          style={{ color: bridgeEnabled ? "var(--ok)" : "var(--muted)" }}
        >
          <span
            aria-hidden
            className="h-2 w-2 shrink-0 rounded-full"
            style={{ background: bridgeEnabled ? "var(--ok)" : "var(--muted)" }}
          />
          {bridgeEnabled ? <PlugZap size={13} aria-hidden /> : <Plug size={13} aria-hidden />}
          <span className="truncate tabular-nums">
            {bridgeEnabled ? `扩展桥接 :${bridgePort}` : "扩展桥接已关闭"}
          </span>
        </button>

        <UpdateFooter />
      </div>
    </nav>
  );
}

function UpdateFooter() {
  const setView = useTasks((s) => s.setView);
  const currentVersion = useUpdater((s) => s.currentVersion);
  const status = useUpdater((s) => s.status);
  const checkResult = useUpdater((s) => s.checkResult);
  const progress = useUpdater((s) => s.progress);
  const openDialog = useUpdater((s) => s.openDialog);

  const showPill =
    status === "available" ||
    status === "downloading" ||
    status === "verifying" ||
    status === "ready" ||
    status === "installing" ||
    (status === "error" && Boolean(checkResult?.hasUpdate));

  let pillLabel = "";
  if (status === "downloading") {
    const pct = progress?.total ? Math.round(percent(progress.downloaded, progress.total)) : null;
    pillLabel = pct !== null ? `更新下载中 ${pct}%` : "更新下载中…";
  } else if (status === "verifying") {
    pillLabel = "正在校验更新…";
  } else if (status === "ready") {
    pillLabel = "点击安装更新";
  } else if (status === "installing") {
    pillLabel = "正在安装更新…";
  } else if (status === "error" && checkResult?.hasUpdate) {
    pillLabel = "更新失败，点击重试";
  } else if (checkResult?.hasUpdate) {
    pillLabel = `发现新版本 v${checkResult.latestVersion}`;
  }

  return (
    <div className="flex flex-col gap-1">
      {showPill && pillLabel && (
        <button
          type="button"
          onClick={openDialog}
          className="flex cursor-pointer items-center gap-1.5 rounded-full border-0 px-3 py-1.5 text-left text-xs font-medium"
          style={{ background: "var(--brand-soft)", color: "var(--brand)" }}
        >
          <ArrowUpCircle size={15} className="shrink-0" aria-hidden />
          <span className="truncate">{pillLabel}</span>
        </button>
      )}
      <button
        type="button"
        onClick={() => setView("settings")}
        className="cursor-pointer rounded-md border-0 bg-transparent px-2.5 py-0.5 text-left text-[11px] tabular-nums hover:underline"
        style={{ color: "var(--muted)" }}
        title="查看版本与更新设置"
      >
        {currentVersion ? `v${currentVersion}` : "版本信息"}
      </button>
    </div>
  );
}
