import { UpdateRail, UpdateDot } from "./SoftwareUpdate";
import { tr } from "../i18n";
import {
  Archive,
  PanelsTopLeft,
  Inbox,
  MessagesSquare,
  Keyboard,
  PackageCheck,
  Search,
  Settings,
  Terminal,
} from "lucide-react";
import type { InboxView } from "../generated";
import { useUiStore } from "../store/uiStore";
import { BrandAppIcon } from "./BrandMark";

export type WorktreeBuildStatus = "idle" | "ready" | "running" | "failed";

interface IconRailProps {
  worktreeBuildStatus: WorktreeBuildStatus;
  canPrepareSeries: boolean;
}

const VIEW_ITEMS: ReadonlyArray<{
  view: InboxView;
  label: string;
  Icon: typeof Inbox;
}> = [
  { view: "involved", get label() { return tr("与我相关"); }, Icon: MessagesSquare },
  { view: "all", get label() { return tr("全部信箱"); }, Icon: Inbox },
];

export function IconRail({ worktreeBuildStatus, canPrepareSeries }: IconRailProps) {
  const selectedView = useUiStore((s) => s.selectedView);
  const showArchived = useUiStore((s) => s.showArchived);
  const activeTab = useUiStore((s) => s.activeTab);
  const workbench = useUiStore((s) => s.workbenchOpen);
  const settingsOpen = useUiStore((s) => s.settingsOpen);
  const setSelectedView = useUiStore((s) => s.setSelectedView);
  const toggleShowArchived = useUiStore((s) => s.toggleShowArchived);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const setPublishPlaceholderOpen = useUiStore((s) => s.setPublishPlaceholderOpen);
  const setActiveTab = useUiStore((s) => s.setActiveTab);
  const setSettingsOpen = useUiStore((s) => s.setSettingsOpen);
  const setShortcutsOpen = useUiStore((s) => s.setShortcutsOpen);

  const statusDotClass =
    worktreeBuildStatus === "failed"
      ? "bg-[#FF3B30]"
      : worktreeBuildStatus === "running"
        ? "bg-[#0071E3]"
        : worktreeBuildStatus === "ready"
          ? "bg-[#34C759]"
          : null;
  const buildRailActive = !settingsOpen && !workbench && activeTab === "build";

  return (
    <nav
      aria-label={tr("主视图导航")}
      className="w-[46px] shrink-0 flex flex-col items-center justify-between py-1.5 select-none"
    >
      <div className="flex flex-col items-center gap-2">
        <BrandAppIcon
          className="w-[30px] h-[30px] rounded-[8px] shadow-[0_2px_6px_rgba(0,0,0,0.16)] mb-2"
          title="Coranto"
          aria-label="Coranto"
        />

        {VIEW_ITEMS.map(({ view, label, Icon }) => {
          const active = !settingsOpen && !workbench && !showArchived && selectedView === view;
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

        <button type="button" title={tr("工作台")} aria-label={tr("工作台")}
          aria-pressed={workbench && !settingsOpen}
          className={`rail-btn ${workbench && !settingsOpen ? "active" : ""}`}
          onClick={() => useUiStore.setState({workbenchOpen:true, settingsOpen:false})}>
          <PanelsTopLeft size={16} />
        </button>
        <button
          type="button"
          className={`rail-btn ${!settingsOpen && !workbench && showArchived ? "active" : ""}`}
          aria-label={tr("已归档")}
          aria-pressed={!settingsOpen && !workbench && showArchived}
          title={tr("已归档条目")}
          onClick={toggleShowArchived}
        >
          <Archive className="w-[16px] h-[16px]" />
        </button>

        <div className="w-5 h-[1px] bg-black/[0.08] my-1" />

        <button
          type="button"
          className="rail-btn"
          aria-label={tr("命令面板")}
          title={tr("命令面板 (⌘K / /)")}
          onClick={() => setCommandPaletteOpen(true)}
        >
          <Search className="w-[16px] h-[16px]" />
        </button>

        <button
          type="button"
          className="rail-btn disabled:opacity-45 disabled:cursor-not-allowed"
          disabled={!canPrepareSeries}
          aria-label={tr("发包与 Cover Letter 编排")}
          title={canPrepareSeries ? tr("发包与 Cover Letter 编排") : tr("请选择邮件列表补丁系列后再发包")}
          onClick={() => setPublishPlaceholderOpen(true)}
        >
          <PackageCheck className="w-[16px] h-[16px]" />
        </button>
      </div>

      <div className="flex flex-col items-center gap-1.5">
        <button
          type="button"
          className={`rail-btn ${buildRailActive ? "active" : ""}`}
          aria-label={tr("本地 Worktree 构建状态")}
          aria-pressed={buildRailActive}
          title={tr("本地 Worktree 与构建状态")}
          onClick={() => {
            setSettingsOpen(false);
            useUiStore.setState({workbenchOpen:false});
            setActiveTab("build");
          }}
        >
          <Terminal className="w-[16px] h-[16px]" />
          {statusDotClass && (
            <span
              data-testid="worktree-build-status-dot"
              data-status={worktreeBuildStatus}
              className={`w-[7px] h-[7px] rounded-full ${statusDotClass} ring-2 ring-[#ECEEF2] absolute top-1.5 right-1.5`}
            />
          )}
        </button>

        <UpdateRail />
        <button
          type="button"
          className={`rail-btn relative ${settingsOpen ? "active" : ""}`}
          aria-label={tr("设置")}
          aria-pressed={settingsOpen}
          title={tr("设置 (⌘,)")}
          onClick={() => setSettingsOpen(!settingsOpen)}
        >
          <Settings className="w-[16px] h-[16px]" />
          <UpdateDot />
        </button>

        <button
          type="button"
          className="rail-btn"
          aria-label={tr("键盘快捷键")}
          title={tr("键盘快捷键 (?)")}
          onClick={() => setShortcutsOpen(true)}
        >
          <Keyboard className="w-[16px] h-[16px]" />
        </button>
      </div>
    </nav>
  );
}
