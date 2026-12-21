import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ArrowDown, ArrowUp, Check, Gauge, Plug, PlugZap } from "lucide-react";
import { api, errorText } from "../lib/api";
import { formatSpeed } from "../lib/format";
import {
  getTotalSpeed,
  getTotalUpSpeed,
  subscribeTotal,
  subscribeTotalUp,
  useTasks,
} from "../stores/tasks";
import { toast } from "./toast";

const SPEED_PRESETS: { kb: number; label: string }[] = [
  { kb: 0, label: "不限速" },
  { kb: 1024, label: "1 MB/s" },
  { kb: 5120, label: "5 MB/s" },
  { kb: 10240, label: "10 MB/s" },
  { kb: 51200, label: "50 MB/s" },
];

function formatLimitLabel(kb: number): string {
  if (kb <= 0) return "不限速";
  const matched = SPEED_PRESETS.find((p) => p.kb === kb);
  if (matched) return matched.label;
  if (kb >= 1024 && kb % 1024 === 0) return `${kb / 1024} MB/s`;
  return `${kb} KB/s`;
}

export function StatusBar() {
  const downSpeed = useSyncExternalStore(subscribeTotal, getTotalSpeed);
  const upSpeed = useSyncExternalStore(subscribeTotalUp, getTotalUpSpeed);
  const active = useTasks((s) => {
    let n = 0;
    for (const id of s.order) if (s.tasks[id]?.status === "downloading") n++;
    return n;
  });
  const queued = useTasks((s) => {
    let n = 0;
    for (const id of s.order) if (s.tasks[id]?.status === "queued") n++;
    return n;
  });
  const seeding = useTasks((s) => {
    let n = 0;
    for (const id of s.order) if (s.tasks[id]?.status === "seeding") n++;
    return n;
  });
  const settings = useTasks((s) => s.settings);
  const setSettings = useTasks((s) => s.setSettings);
  const setView = useTasks((s) => s.setView);

  const [menuOpen, setMenuOpen] = useState(false);
  const [savingLimit, setSavingLimit] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [menuOpen]);

  const currentLimitKb = settings?.speedLimitKb ?? 0;
  const bridgeEnabled = settings?.bridgeEnabled ?? false;
  const bridgePort = settings?.bridgePort ?? 16800;

  const applySpeedLimit = async (kb: number, label: string) => {
    setMenuOpen(false);
    if (!settings || settings.speedLimitKb === kb) return;
    setSavingLimit(true);
    try {
      const updated = await api.saveSettings({ ...settings, speedLimitKb: kb });
      setSettings(updated);
      toast(`全局限速已设为:${label}`);
    } catch (e) {
      toast(`更新限速失败:${errorText(e)}`);
    } finally {
      setSavingLimit(false);
    }
  };

  return (
    <footer
      className="flex shrink-0 items-center gap-4 px-4 py-1.5 text-xs"
      style={{ background: "var(--panel)", borderTop: "1px solid var(--line)", color: "var(--muted)" }}
    >
      <span
        className="flex items-center gap-1 tabular-nums"
        title="所有任务合计的实时下载速度"
        style={{ color: active > 0 || downSpeed > 0 ? "var(--text)" : "var(--muted)" }}
      >
        <ArrowDown size={14} aria-hidden style={{ color: active > 0 ? "var(--brand)" : undefined }} />
        <span>
          下载:{active > 0 || downSpeed > 0 ? (downSpeed > 0 ? formatSpeed(downSpeed) : "0 B/s") : "无任务"}
        </span>
      </span>

      <span
        className="flex items-center gap-1 tabular-nums"
        title="BT 做种合计的实时上传速度"
        style={{ color: seeding > 0 || upSpeed > 0 ? "var(--text)" : "var(--muted)" }}
      >
        <ArrowUp size={14} aria-hidden style={{ color: seeding > 0 || upSpeed > 0 ? "var(--badge-bt)" : undefined }} />
        <span>上传:{upSpeed > 0 ? formatSpeed(upSpeed) : "0 B/s"}</span>
      </span>

      <span className="hidden tabular-nums sm:inline">
        下载中 {active} 个{queued > 0 ? ` · 等待中 ${queued} 个` : ""}
        {seeding > 0 ? ` · 做种中 ${seeding} 个` : ""}
      </span>

      <div className="ml-auto flex items-center gap-3">
        <div ref={menuRef} className="relative">
          <button
            type="button"
            disabled={!settings || savingLimit}
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            aria-label={`快速限速设置，当前${formatLimitLabel(currentLimitKb)}`}
            title="点击快速切换全局下载限速"
            onClick={() => setMenuOpen((open) => !open)}
            className="flex cursor-pointer items-center gap-1 rounded-md border-0 bg-transparent px-2 py-0.5 text-xs transition-colors hover:bg-[var(--panel-hover)] disabled:cursor-default disabled:opacity-50"
            style={{ color: currentLimitKb > 0 ? "var(--warn)" : "var(--muted)" }}
          >
            <Gauge size={13} aria-hidden />
            <span className="tabular-nums">限速:{formatLimitLabel(currentLimitKb)}</span>
          </button>

          {menuOpen && (
            <div
              role="menu"
              aria-label="全局限速预设"
              className="surface-elevated absolute bottom-full right-0 z-40 mb-1.5 min-w-36 p-1"
            >
              {SPEED_PRESETS.map((preset) => {
                const checked = currentLimitKb === preset.kb;
                return (
                  <button
                    key={preset.kb}
                    type="button"
                    role="menuitemradio"
                    aria-checked={checked}
                    onClick={() => void applySpeedLimit(preset.kb, preset.label)}
                    className={`flex w-full cursor-pointer items-center justify-between gap-3 rounded-lg border-0 px-2.5 py-1.5 text-left text-xs transition-colors ${
                      checked
                        ? "bg-[var(--brand-soft)] font-semibold text-[var(--brand)]"
                        : "bg-transparent text-[var(--text)] hover:bg-[var(--panel-hover)]"
                    }`}
                  >
                    <span className="tabular-nums">{preset.label}</span>
                    {checked && <Check size={13} aria-hidden />}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <button
          type="button"
          onClick={() => setView("settings")}
          title={
            bridgeEnabled
              ? `扩展桥接监听 127.0.0.1:${bridgePort}（点击前往设置）`
              : "扩展桥接已关闭（点击前往设置）"
          }
          className="flex cursor-pointer items-center gap-1 rounded-md border-0 bg-transparent px-2 py-0.5 text-xs transition-colors hover:bg-[var(--panel-hover)]"
          style={{ color: bridgeEnabled ? "var(--ok)" : "var(--muted)" }}
        >
          {bridgeEnabled ? <PlugZap size={13} aria-hidden /> : <Plug size={13} aria-hidden />}
          <span className="tabular-nums">{bridgeEnabled ? `扩展桥接 :${bridgePort}` : "桥接已关闭"}</span>
        </button>
      </div>
    </footer>
  );
}
