import { Download, CheckCircle2, Trash2, Settings as Cog, Zap } from "lucide-react";
import { inView, useTasks, type View } from "../stores/tasks";

const ITEMS: { view: View; label: string; icon: typeof Download }[] = [
  { view: "downloading", label: "正在下载", icon: Download },
  { view: "completed", label: "已完成", icon: CheckCircle2 },
  { view: "trash", label: "回收站", icon: Trash2 },
  { view: "settings", label: "设置", icon: Cog },
];

function Count({ view }: { view: View }) {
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
    <span className="ml-auto rounded-full px-2 text-xs" style={{ background: "var(--brand-soft)", color: "var(--brand)" }}>
      {n}
    </span>
  );
}

export function Sidebar() {
  const current = useTasks((s) => s.view);
  const setView = useTasks((s) => s.setView);
  return (
    <nav aria-label="主导航" className="flex w-52 shrink-0 flex-col gap-1 p-3" style={{ background: "var(--panel)", borderRight: "1px solid var(--line)" }}>
      <div className="mb-3 flex items-center gap-2 px-2 py-2 text-lg font-bold" style={{ color: "var(--brand)" }}>
        <Zap size={22} aria-hidden /> my-flash
      </div>
      {ITEMS.map(({ view, label, icon: Icon }) => {
        const active = current === view;
        return (
          <button
            key={view}
            onClick={() => setView(view)}
            aria-current={active ? "page" : undefined}
            className="flex cursor-pointer items-center gap-2 rounded-lg border-0 px-3 py-2 text-left"
            style={{
              background: active ? "var(--brand-soft)" : "transparent",
              color: active ? "var(--brand)" : "var(--text)",
              fontWeight: active ? 600 : 400,
            }}
          >
            <Icon size={18} aria-hidden />
            {label}
            <Count view={view} />
          </button>
        );
      })}
    </nav>
  );
}
