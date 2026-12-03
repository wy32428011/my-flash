import { useSyncExternalStore } from "react";
import { ArrowDown } from "lucide-react";
import { getTotalSpeed, subscribeTotal, useTasks } from "../stores/tasks";
import { formatSpeed } from "../lib/format";

export function StatusBar() {
  const speed = useSyncExternalStore(subscribeTotal, getTotalSpeed);
  const active = useTasks((s) => s.order.filter((id) => s.tasks[id]?.status === "downloading").length);
  const queued = useTasks((s) => s.order.filter((id) => s.tasks[id]?.status === "queued").length);
  const seeding = useTasks((s) => s.order.filter((id) => s.tasks[id]?.status === "seeding").length);
  return (
    <footer
      className="flex shrink-0 items-center gap-4 px-4 py-1.5 text-xs"
      style={{ background: "var(--panel)", borderTop: "1px solid var(--line)", color: "var(--muted)" }}
    >
      <span className="flex items-center gap-1" title="所有任务合计的实时下载速度">
        <ArrowDown size={14} aria-hidden />
        总下载速度:{active > 0 ? formatSpeed(speed) || "0 B/s" : "无下载任务"}
      </span>
      <span>
        下载中 {active} 个{queued > 0 ? ` · 等待中 ${queued} 个` : ""}
        {seeding > 0 ? ` · 做种中 ${seeding} 个` : ""}
      </span>
    </footer>
  );
}
