import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import { api, errorText, type Settings } from "../../lib/api";
import { useTasks } from "../../stores/tasks";
import { toast } from "../../components/toast";

function Field({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="grid items-center gap-3 py-3" style={{ gridTemplateColumns: "180px 1fr", borderBottom: "1px solid var(--line)" }}>
      <div>
        <div className="font-medium">{label}</div>
        {hint && (
          <div className="text-xs" style={{ color: "var(--muted)" }}>
            {hint}
          </div>
        )}
      </div>
      <div>{children}</div>
    </div>
  );
}

const inputStyle = { background: "var(--bg)", border: "1px solid var(--line)", color: "var(--text)" } as const;

export function SettingsPage() {
  const saved = useTasks((s) => s.settings);
  const setSettings = useTasks((s) => s.setSettings);
  const [draft, setDraft] = useState<Settings | null>(saved);
  const [autostart, setAutostart] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => setDraft(saved), [saved]);
  useEffect(() => {
    isEnabled()
      .then(setAutostart)
      .catch(() => undefined);
  }, []);

  if (!draft) return null;
  const set = <K extends keyof Settings>(k: K, v: Settings[K]) => setDraft({ ...draft, [k]: v });
  const num = (v: string, min: number, max: number) => Math.min(max, Math.max(min, Math.floor(Number(v) || 0)));
  const dirty = JSON.stringify(draft) !== JSON.stringify(saved);

  const save = async () => {
    setBusy(true);
    try {
      setSettings(await api.saveSettings(draft));
      toast("设置已保存");
    } catch (e) {
      toast(`保存失败:${errorText(e)}`);
    } finally {
      setBusy(false);
    }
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

  return (
    <div className="flex-1 overflow-auto p-6" style={{ background: "var(--panel)" }}>
      <h1 className="mb-2 mt-0 text-lg font-semibold">设置</h1>
      <div className="max-w-2xl">
        <Field label="默认下载目录">
          <div className="flex gap-2">
            <input value={draft.downloadDir} onChange={(e) => set("downloadDir", e.target.value)} aria-label="默认下载目录" className="min-w-0 flex-1 rounded-lg px-2 py-1.5" style={inputStyle} />
            <button
              className="cursor-pointer rounded-lg px-3"
              style={inputStyle}
              onClick={async () => {
                const d = await open({ directory: true, defaultPath: draft.downloadDir || undefined });
                if (typeof d === "string") set("downloadDir", d);
              }}
            >
              浏览
            </button>
          </div>
        </Field>
        <Field label="同时下载任务数" hint="1–10">
          <input type="number" min={1} max={10} value={draft.maxConcurrent} onChange={(e) => set("maxConcurrent", num(e.target.value, 1, 10))} aria-label="同时下载任务数" className="w-24 rounded-lg px-2 py-1.5" style={inputStyle} />
        </Field>
        <Field label="单任务连接数" hint="1–32,新任务默认值">
          <input type="number" min={1} max={32} value={draft.connections} onChange={(e) => set("connections", num(e.target.value, 1, 32))} aria-label="单任务连接数" className="w-24 rounded-lg px-2 py-1.5" style={inputStyle} />
        </Field>
        <Field label="全局限速" hint="KB/s,0 表示不限速">
          <input type="number" min={0} value={draft.speedLimitKb} onChange={(e) => set("speedLimitKb", num(e.target.value, 0, 10_000_000))} aria-label="全局限速" className="w-32 rounded-lg px-2 py-1.5" style={inputStyle} />
        </Field>
        <Field label="代理" hint="默认 http://127.0.0.1:7890,HTTP 下载均经此代理;留空则使用系统代理。BT 仅支持 SOCKS5 代理(socks5://),填写 HTTP 代理时 BT 将直连">
          <input value={draft.proxy} onChange={(e) => set("proxy", e.target.value)} placeholder="http://127.0.0.1:7890" aria-label="代理" className="w-full rounded-lg px-2 py-1.5" style={inputStyle} />
        </Field>
        <Field label="完成后继续做种" hint="BT 任务下载完成后继续上传;暂停即停止做种">
          <input type="checkbox" checked={draft.seedAfterComplete} onChange={(e) => set("seedAfterComplete", e.target.checked)} aria-label="完成后继续做种" />
        </Field>
        <Field label="监听剪贴板" hint="复制下载链接时自动弹出新建任务">
          <input type="checkbox" checked={draft.clipboardWatch} onChange={(e) => set("clipboardWatch", e.target.checked)} aria-label="监听剪贴板" />
        </Field>
        <Field label="关闭窗口时最小化到托盘">
          <input type="checkbox" checked={draft.closeToTray} onChange={(e) => set("closeToTray", e.target.checked)} aria-label="关闭窗口时最小化到托盘" />
        </Field>
        <Field label="开机自启">
          <input type="checkbox" checked={autostart} onChange={(e) => toggleAutostart(e.target.checked)} aria-label="开机自启" />
        </Field>
        <div className="mt-4 flex gap-2">
          <button className="cursor-pointer rounded-lg border-0 px-5 py-1.5 font-medium text-white disabled:opacity-50" style={{ background: "var(--brand)" }} onClick={save} disabled={!dirty || busy}>
            保存
          </button>
          <button className="cursor-pointer rounded-lg px-4 py-1.5 disabled:opacity-50" style={inputStyle} onClick={() => setDraft(saved)} disabled={!dirty || busy}>
            还原
          </button>
        </div>
      </div>
    </div>
  );
}
