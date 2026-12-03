import { Plus, Search, Pause, Play } from "lucide-react";
import { api, errorText } from "../../lib/api";
import { useTasks } from "../../stores/tasks";
import { toast } from "../../components/toast";

const TITLES = { downloading: "正在下载", completed: "已完成", trash: "回收站", settings: "设置" } as const;

export function TopBar() {
  const view = useTasks((s) => s.view);
  const search = useTasks((s) => s.search);
  const setSearch = useTasks((s) => s.setSearch);
  const openNewTask = useTasks((s) => s.openNewTask);

  const run = (p: Promise<unknown>) => p.catch((e) => toast(errorText(e)));

  return (
    <header className="flex shrink-0 items-center gap-3 px-4 py-3" style={{ background: "var(--panel)", borderBottom: "1px solid var(--line)" }}>
      <h1 className="m-0 mr-2 text-base font-semibold">{TITLES[view]}</h1>
      <button
        onClick={() => openNewTask()}
        className="flex cursor-pointer items-center gap-1 rounded-lg border-0 px-3 py-1.5 font-medium text-white"
        style={{ background: "var(--brand)" }}
      >
        <Plus size={16} aria-hidden /> 新建任务
      </button>
      {view === "downloading" && (
        <>
          <button aria-label="全部开始" title="全部开始" onClick={() => run(api.resumeAll())} className="icon-btn">
            <Play size={16} />
          </button>
          <button aria-label="全部暂停" title="全部暂停" onClick={() => run(api.pauseAll())} className="icon-btn">
            <Pause size={16} />
          </button>
        </>
      )}
      <label className="relative ml-auto">
        <span className="sr-only">搜索任务</span>
        <Search size={15} aria-hidden className="absolute left-2.5 top-2.5" style={{ color: "var(--muted)" }} />
        <input
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          placeholder="搜索文件名或链接"
          className="w-60 rounded-lg py-1.5 pl-8 pr-3"
          style={{ background: "var(--bg)", border: "1px solid var(--line)", color: "var(--text)" }}
        />
      </label>
    </header>
  );
}
