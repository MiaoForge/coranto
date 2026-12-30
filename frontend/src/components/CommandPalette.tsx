import { tr } from "../i18n";
import { useDialogFocus } from "../hooks/useDialogFocus";
import { useEffect, useMemo, useState } from "react";
import { Command } from "cmdk";
import type { InboxItemSummaryDto, RepositoryDto } from "../generated";
import { WORKSPACE_TABS, useUiStore } from "../store/uiStore";
import { BrandMark } from "./BrandMark";

const MAX_DISPLAYED_ITEMS = 20;

interface CommandPaletteProps {
  items: ReadonlyArray<InboxItemSummaryDto>;
  repos: ReadonlyArray<RepositoryDto>;
  onRefresh: () => void;
}

export function CommandPalette({
  items,
  repos,
  onRefresh,
}: CommandPaletteProps) {
  const open = useUiStore((s) => s.commandPaletteOpen);
  const setCommandPaletteOpen = useUiStore((s) => s.setCommandPaletteOpen);
  const setSelectedView = useUiStore((s) => s.setSelectedView);
  const setTriageFilter = useUiStore((s) => s.setTriageFilter);
  const toggleRepoFilter = useUiStore((s) => s.toggleRepoFilter);
  const setSelectedItemId = useUiStore((s) => s.setSelectedItemId);
  const setActiveTab = useUiStore((s) => s.setActiveTab);
  const toggleDrawer = useUiStore((s) => s.toggleDrawer);
  const setSettingsOpen = useUiStore((s) => s.setSettingsOpen);
  const openSettings = useUiStore((s) => s.openSettings);
  const setShortcutsOpen = useUiStore((s) => s.setShortcutsOpen);
  const [search, setSearch] = useState("");

  useEffect(() => {
    if (!open) {
      setSearch("");
    }
  }, [open]);

  // Filter across ALL loaded inbox items BEFORE slicing so items past the
  // first 20 remain searchable while keeping the rendered list bounded.
  const displayedItems = useMemo(() => {
    const terms = search
      .trim()
      .toLowerCase()
      .split(/\s+/)
      .filter((t) => t.length > 0);
    if (terms.length === 0) {
      return items.slice(0, MAX_DISPLAYED_ITEMS);
    }
    const matched = items.filter((item) => {
      const haystack =
        `${item.title} ${item.repo_display_name} ${item.external_id}`.toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
    return matched.slice(0, MAX_DISPLAYED_ITEMS);
  }, [items, search]);

  const dialogRef = useDialogFocus(open);
  if (!open) {
    return null;
  }

  const runAndClose = (action: () => void) => {
    action();
    setCommandPaletteOpen(false);
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/[0.16] flex items-start justify-center pt-[14vh] p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          setCommandPaletteOpen(false);
        }
      }}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        role="dialog"
        aria-modal="true"
        aria-label={tr("命令面板")}
        className="raycast-glass animate-pop w-full max-w-[540px] rounded-[14px] max-h-[80vh] overflow-y-auto"
      >
        <Command label={tr("命令面板")}>
          <div className="hairline-b px-4 py-3">
            <Command.Input
              value={search}
              onValueChange={setSearch}
              placeholder={tr("输入命令、视图或补丁标题…")}
              className="w-full bg-transparent text-[14px] text-[#1D1D1F] placeholder:text-[#86868B] outline-none"
            />
          </div>

          <Command.List className="max-h-[340px] overflow-y-auto p-2">
            <Command.Empty className="py-8 text-center text-[12.5px] text-[#86868B]">
              {tr("无匹配命令或条目")}
            </Command.Empty>

            <Command.Group heading={tr("视图")}>
              <Command.Item onSelect={() => runAndClose(() => setSelectedView("involved"))}>
                <span>{tr("与我相关")}</span>
              </Command.Item>
              <Command.Item onSelect={() => runAndClose(() => setSelectedView("all"))}>
                <span>{tr("全部信箱")}</span>
              </Command.Item>
              <Command.Item onSelect={() => runAndClose(() => setTriageFilter("snoozed"))}>
                <span>{tr("稍后处理")}</span>
              </Command.Item>
              <Command.Item onSelect={() => runAndClose(() => setTriageFilter("muted"))}>
                <span>{tr("已静音线程")}</span>
              </Command.Item>
              <Command.Item onSelect={() => runAndClose(() => setTriageFilter("archived"))}>
                <span>{tr("已归档条目")}</span>
              </Command.Item>
            </Command.Group>

            <Command.Group heading={tr("标签页")}>
              {WORKSPACE_TABS.map((tab) => (
                <Command.Item
                  key={tab.id}
                  onSelect={() =>
                    runAndClose(() => {
                      setSettingsOpen(false);
                      setActiveTab(tab.id);
                    })
                  }
                >
                  <span>{tr("切换到「{0}」", tab.label)}</span>
                  <kbd className="kbd-hint">
                    {tab.id === "reply" ? `${tab.keyHint} / r` : tab.keyHint}
                  </kbd>
                </Command.Item>
              ))}
            </Command.Group>

            <Command.Group heading={tr("工作台操作")}>
              <Command.Item
                onSelect={() =>
                  runAndClose(() => {
                    setSettingsOpen(false);
                    onRefresh();
                  })
                }
              >
                <span>{tr("手动同步当前仓库或队列")}</span>
              </Command.Item>
              <Command.Item
                onSelect={() =>
                  runAndClose(() => {
                    setSettingsOpen(false);
                    toggleDrawer();
                  })
                }
              >
                <span>{tr("收起 / 展开队列抽屉")}</span>
                <kbd className="kbd-hint">b</kbd>
              </Command.Item>
              <Command.Item onSelect={() => runAndClose(() => openSettings())}>
                <span>{tr("打开设置")}</span>
                <kbd className="kbd-hint">⌘,</kbd>
              </Command.Item>
              <Command.Item onSelect={() => runAndClose(() => setShortcutsOpen(true))}>
                <span>{tr("查看键盘快捷键")}</span>
                <kbd className="kbd-hint">?</kbd>
              </Command.Item>
            </Command.Group>

            {repos.length > 0 && (
              <Command.Group heading={tr("仓库过滤")}>
                {repos.map((repo) => (
                  <Command.Item
                    key={repo.id}
                    value={`${repo.display_name} ${repo.slug}`}
                    onSelect={() => runAndClose(() => toggleRepoFilter(repo.id))}
                  >
                    <span>{repo.display_name}</span>
                    <span className="font-mono-code text-[11px] text-[#86868B]">
                      {repo.slug}
                    </span>
                  </Command.Item>
                ))}
              </Command.Group>
            )}

            {displayedItems.length > 0 && (
              <Command.Group heading={tr("跳转条目")}>
                {displayedItems.map((item) => (
                  <Command.Item
                    key={item.id}
                    value={`${item.title} ${item.repo_display_name} ${item.external_id}`}
                    onSelect={() =>
                      runAndClose(() => {
                        setSettingsOpen(false);
                        setSelectedItemId(item.id);
                      })
                    }
                  >
                    <span className="truncate">{item.title}</span>
                    <span className="font-mono-code text-[11px] text-[#86868B] shrink-0">
                      {item.repo_display_name}
                    </span>
                  </Command.Item>
                ))}
              </Command.Group>
            )}
          </Command.List>

          <div className="px-4 py-2 hairline-t bg-black/[0.02] flex items-center justify-between text-[11px] text-[#86868B]">
            <span className="inline-flex items-center gap-1.5">
              <BrandMark className="w-3.5 h-3.5 shrink-0" />
              <span>{tr("Coranto · 工作台")}</span>
            </span>
            <span>
              <kbd className="kbd-hint">Esc</kbd> {tr("关闭")}
            </span>
          </div>
        </Command>
      </div>
    </div>
  );
}
