import {
  Archive,
  GitMerge,
  GitPullRequest,
  Inbox,
  Keyboard,
  PackageCheck,
  Search,
  Send,
  SlidersHorizontal,
  Terminal,
} from "lucide-react";
import type { InboxView } from "../generated";
import { useUiStore } from "../store/uiStore";

interface IconRailProps {
  hasSyncFailure: boolean;
  isSyncing: boolean;
}

const VIEW_ITEMS: ReadonlyArray<{
  view: InboxView;
  label: string;
  Icon: typeof Inbox;
}> = [
  { view: "all", label: "全部信箱", Icon: Inbox },
  { view: "to_review", label: "待我评审", Icon: GitPullRequest },
  { view: "authored", label: "我提交的", Icon: Send },
];

export function IconRail({ hasSyncFailure, isSyncing }: IconRailProps) {
  const selectedView = useUiStore((s) => s.selectedView);
  const showArchived = useUiStore((s) => s.showArchived);
  const setSelectedView = useUiStore((s) => s.setSelectedView);
  const toggleShowArchived = useUiStore((s) => s.toggleShowArchived);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const setPublishPlaceholderOpen = useUiStore((s) => s.setPublishPlaceholderOpen);
  const setActiveTab = useUiStore((s) => s.setActiveTab);
  const setSettingsOpen = useUiStore((s) => s.setSettingsOpen);
  const setShortcutsOpen = useUiStore((s) => s.setShortcutsOpen);

  const statusDotClass = hasSyncFailure
    ? "bg-[#FF3B30]"
    : isSyncing
      ? "bg-[#0071E3]"
      : "bg-[#34C759]";

  return (
    <nav
      aria-label="主视图导航"
      className="w-[46px] shrink-0 flex flex-col items-center justify-between py-1.5 select-none"
    >
      <div className="flex flex-col items-center gap-2">
        <div
          className="w-[30px] h-[30px] rounded-[8px] bg-[#1D1D1F] text-white flex items-center justify-center shadow-[0_2px_6px_rgba(0,0,0,0.16)] mb-2"
          title="Coranto"
          aria-label="Coranto"
        >
          <GitMerge className="w-3.5 h-3.5" />
        </div>

        {VIEW_ITEMS.map(({ view, label, Icon }) => {
          const active = !showArchived && selectedView === view;
          return (
            <button
              key={view}
              type="button"
              className={`rail-btn ${active ? "active" : ""}`}
              aria-label={label}
              aria-pressed={active}
              title={label}
              onClick={() => setSelectedView(view)}
            >
              <Icon className="w-[16px] h-[16px]" />
            </button>
          );
        })}

        <button
          type="button"
          className={`rail-btn ${showArchived ? "active" : ""}`}
          aria-label="已归档"
          aria-pressed={showArchived}
          title="已归档条目"
          onClick={toggleShowArchived}
        >
          <Archive className="w-[16px] h-[16px]" />
        </button>

        <div className="w-5 h-[1px] bg-black/[0.08] my-1" />

        <button
          type="button"
          className="rail-btn"
          aria-label="命令面板"
          title="命令面板 (⌘K / /)"
          onClick={() => setCommandPaletteOpen(true)}
        >
          <Search className="w-[16px] h-[16px]" />
        </button>

        <button
          type="button"
          className="rail-btn"
          aria-label="发包与 Cover Letter 编排"
          title="发包与 Cover Letter 编排（M3）"
          onClick={() => setPublishPlaceholderOpen(true)}
        >
          <PackageCheck className="w-[16px] h-[16px]" />
        </button>
      </div>

      <div className="flex flex-col items-center gap-1.5">
        <button
          type="button"
          className="rail-btn"
          aria-label="本地 Worktree 构建状态"
          title="构建与 Worktree（M2）"
          onClick={() => setActiveTab("build")}
        >
          <Terminal className="w-[16px] h-[16px]" />
          <span
            className={`w-[7px] h-[7px] rounded-full ${statusDotClass} ring-2 ring-[#ECEEF2] absolute top-1.5 right-1.5`}
          />
        </button>

        <button
          type="button"
          className="rail-btn"
          aria-label="仓库与订阅设置"
          title="仓库、订阅与导出"
          onClick={() => setSettingsOpen(true)}
        >
          <SlidersHorizontal className="w-[16px] h-[16px]" />
        </button>

        <button
          type="button"
          className="rail-btn"
          aria-label="键盘快捷键"
          title="键盘快捷键 (?)"
          onClick={() => setShortcutsOpen(true)}
        >
          <Keyboard className="w-[16px] h-[16px]" />
        </button>
      </div>
    </nav>
  );
}
