import { tr } from "../i18n";
import { useAgentConversation } from "../store/useAgentConversation";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ChevronDown,
  ChevronRight,
  ChevronsDown,
  ChevronsUp,
  Folder,
  FolderOpen,
  GitCompare,
  Layers,
  PanelLeft,
  Plus,
  WrapText,
  X,
} from "lucide-react";
import type {
  DiffFileDto,
  EnsembleRunListResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
  NavigationTargetDto,
  ProtocolKind,
  RangeDiffEntryStatus,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { generateDraftId, useMarginStore } from "../store/marginStore";
import {
  type CodeAnchor,
  type DiffViewMode,
  type PendingCodeJump,
  type ReplyTarget,
  useUiStore,
} from "../store/uiStore";
import {
  buildFileDirectoryTree,
  flattenDiffRows,
  formatUnavailableReason,
  hunkContextKey,
  type DiffTreeNode,
  type HunkExpandedContext,
  type InlineAnnotationSlot,
  type VirtualDiffRow,
} from "../utils/diffLayout";
import { diffLineKey, normalizeRepoPath, resolveDiffAnchor } from "../utils/discussion";
import {
  enqueueDraftOperation,
  reconcileSavedDraftSnapshot,
} from "../utils/draftQueue";
import {
  agentCommentToMarginSuggestion,
  buildBezierConnectorPaths,
  clusterMarginCards,
  computeNonCrossingMarginLayout,
  type AiSuggestionFixture,
  type MarginCommentDraft,
  type MarginConnectorPath,
} from "../utils/marginLayout";
import {
  buildMailingListInlineDraftSavePayload,
  extractDiffLineContent,
  inlineCommentToMarginDraft,
  mergePrInlineDraftMutation,
  type PrInlineDraftMutation,
} from "../utils/replyComposer";
import {
  useShikiBatchHighlighter,
  type HighlightToken,
} from "../utils/shiki";
import {
  InlineCommentComposer,
  InlineDraftCard,
  MarginCard,
} from "./MarginOverlays";
import { EnsemblePanel, type EnsembleAdoptionEvent } from "./EnsemblePanel";

const FALLBACK_WINDOW_SIZE = 120;
const EMPTY_DRAFTS: MarginCommentDraft[] = [];
const EMPTY_IDS: string[] = [];
const EMPTY_EDITS: Record<string, string> = {};

interface ActiveLineComposer {
  fileIndex: number;
  hunkIndex: number;
  filePath: string;
  side: "old" | "new";
  anchorLine: number;
  startLine: number;
  endLine: number;
  patchIndex?: number;
  messageId?: string;
}

function findLineKeyForFileRangeEnd(
  files: ReadonlyArray<DiffFileDto>,
  filePath: string,
  side: "old" | "new",
  targetLine: number,
  patchIndex?: number,
  messageId?: string,
): string | null {
  const norm = normalizeRepoPath(filePath);
  const candidateIndices: number[] = [];
  for (let i = 0; i < files.length; i += 1) {
    const f = files[i];
    if (!f) {
      continue;
    }
    const paths = [f.display_path, f.new_path, f.old_path];
    if (paths.some((p) => p !== undefined && normalizeRepoPath(p) === norm)) {
      candidateIndices.push(i);
    }
  }
  const ordered = [
    ...candidateIndices.filter((i) => {
      const f = files[i]!;
      return (
        (messageId !== undefined && f.message_id === messageId) ||
        (patchIndex !== undefined && f.patch_index === patchIndex)
      );
    }),
    ...candidateIndices.filter((i) => {
      const f = files[i]!;
      return !(
        (messageId !== undefined && f.message_id === messageId) ||
        (patchIndex !== undefined && f.patch_index === patchIndex)
      );
    }),
  ];

  for (const fIdx of ordered) {
    const f = files[fIdx]!;
    for (let hIdx = 0; hIdx < f.hunks.length; hIdx += 1) {
      const hunk = f.hunks[hIdx]!;
      for (let lIdx = 0; lIdx < hunk.lines.length; lIdx += 1) {
        const line = hunk.lines[lIdx]!;
        const num = side === "old" ? line.old_line : line.new_line;
        if (num === targetLine) {
          return diffLineKey(fIdx, hIdx, lIdx);
        }
      }
    }
  }
  return null;
}

function matchFileIndexForTarget(
  files: ReadonlyArray<DiffFileDto>,
  target: NavigationTargetDto,
): number {
  return files.findIndex((file) => {
    if (target.file_path) {
      const targetPath = normalizeRepoPath(target.file_path);
      return [file.display_path, file.new_path, file.old_path].some(
        (p) => p !== undefined && normalizeRepoPath(p) === targetPath,
      );
    }
    if (target.message_id && file.message_id === target.message_id) {
      return true;
    }
    if (
      target.patch_index !== undefined &&
      file.patch_index === target.patch_index
    ) {
      return true;
    }
    return false;
  });
}

function matchNavIndexForFile(
  targets: ReadonlyArray<NavigationTargetDto>,
  file: DiffFileDto,
): number {
  const normPath = normalizeRepoPath(file.display_path);
  return targets.findIndex((target) => {
    if (target.file_path) {
      return normalizeRepoPath(target.file_path) === normPath;
    }
    if (file.message_id && target.message_id === file.message_id) {
      return true;
    }
    if (
      file.patch_index !== undefined &&
      target.patch_index === file.patch_index
    ) {
      return true;
    }
    return false;
  });
}

interface DiffTabProps {
  itemId: string;
  protocol: ProtocolKind;
  latestRevision: string;
  diff: ItemDiffResponse | null;
  discussion: ItemDiscussionResponse | null;
  navigationTargets: ReadonlyArray<NavigationTargetDto>;
  isLoading: boolean;
  errorMessage: string | null;
  activeJump: PendingCodeJump | null;
  onClearJump: () => void;
  onToggleViewed: (revision: string, filePath: string, viewed: boolean) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
}

function formatJumpLocation(anchor: CodeAnchor): string {
  return anchor.endLine !== undefined && anchor.endLine !== anchor.startLine
    ? `${anchor.filePath}:${anchor.startLine}-${anchor.endLine}`
    : `${anchor.filePath}:${anchor.startLine}`;
}

function fileStatusBadge(status: DiffFileDto["status"]): {
  label: string;
  className: string;
} {
  switch (status) {
    case "added":
      return { label: "A", className: "text-[#1A7F37]" };
    case "deleted":
      return { label: "D", className: "text-[#CF222E]" };
    case "renamed":
      return { label: "R", className: "text-[#6E6E73]" };
    case "binary":
      return { label: "B", className: "text-[#6E6E73]" };
    case "modified":
      return { label: "M", className: "text-[#9A6700]" };
  }
}

function rangeStatusBadge(status: RangeDiffEntryStatus): {
  symbol: string;
  label: string;
  className: string;
} {
  switch (status) {
    case "equal":
      return { symbol: "=", label: tr("未变"), className: "text-[#6E6E73] bg-black/[0.04]" };
    case "modified":
      return { symbol: "!", label: tr("有改动"), className: "text-[#9A6700] bg-[#FF9500]/12" };
    case "removed":
      return { symbol: "<", label: tr("已移除"), className: "text-[#CF222E] bg-[#CF222E]/10" };
    case "added":
      return { symbol: ">", label: tr("新增"), className: "text-[#1A7F37] bg-[#34C759]/12" };
  }
}

function HighlightedCode({
  tokens,
  content,
  wrap = false,
}: {
  tokens?: ReadonlyArray<HighlightToken>;
  content: string;
  wrap?: boolean;
}) {
  const lineTokens = tokens ?? [{ content }];

  return (
    <span
      className={
        wrap
          ? "whitespace-pre-wrap break-words min-w-0"
          : "whitespace-pre min-w-0"
      }
    >
      {lineTokens.map((tok, idx) => (
        <span
          key={idx}
          style={tok.color ? { color: tok.color } : undefined}
        >
          {tok.content}
        </span>
      ))}
    </span>
  );
}

function FileTreeBranch({
  nodes,
  currentFile,
  depth,
  collapsedDirs,
  onToggleDir,
  onSelectFile,
  onToggleViewed,
}: {
  nodes: ReadonlyArray<DiffTreeNode>;
  currentFile: number;
  depth: number;
  collapsedDirs: ReadonlySet<string>;
  onToggleDir: (path: string) => void;
  onSelectFile: (fileIndex: number) => void;
  onToggleViewed: (filePath: string, viewed: boolean) => void;
}) {
  return (
    <ul className="space-y-0.5">
      {nodes.map((node) => {
        if (node.kind === "dir") {
          const isCollapsed = collapsedDirs.has(node.path);
          return (
            <li key={`dir:${node.path}`}>
              <button
                type="button"
                aria-expanded={!isCollapsed}
                style={{ paddingLeft: `${4 + Math.min(depth, 6) * 8}px` }}
                className="w-full py-1 pr-2 rounded-[6px] flex items-center gap-1.5 text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
                onClick={() => onToggleDir(node.path)}
              >
                {isCollapsed ? (
                  <ChevronRight className="w-3 h-3 shrink-0" />
                ) : (
                  <ChevronDown className="w-3 h-3 shrink-0" />
                )}
                {isCollapsed ? (
                  <Folder className="w-3.5 h-3.5 shrink-0 text-[#86868B]" />
                ) : (
                  <FolderOpen className="w-3.5 h-3.5 shrink-0 text-[#86868B]" />
                )}
                <span className="truncate font-medium">{node.name}</span>
              </button>
              {!isCollapsed && (
                <FileTreeBranch
                  nodes={node.children}
                  currentFile={currentFile}
                  depth={depth + 1}
                  collapsedDirs={collapsedDirs}
                  onToggleDir={onToggleDir}
                  onSelectFile={onSelectFile}
                  onToggleViewed={onToggleViewed}
                />
              )}
            </li>
          );
        }

        const badge = fileStatusBadge(node.file.status);
        // Keep the distinguishing suffix visible when sibling names share a prefix.
        const name = Array.from(node.name);
        const suffix = name.length > 14 ? name.splice(-7).join("") : "";
        return (
          <li
            key={`file:${node.path}:${node.fileIndex}`}
            style={{ paddingLeft: `${4 + Math.min(depth, 6) * 8}px` }}
            className={`py-1 pr-1 rounded-[6px] flex items-center gap-1 text-ui-meta ${
              currentFile === node.fileIndex ? "bg-[#0071E3]/10 font-medium" : "hover:bg-black/[0.04]"
            }`}
          >
            <input
              type="checkbox"
              checked={node.file.viewed}
              aria-label={tr("标记 {0} 已阅", node.file.display_path)}
              className="w-3.5 h-3.5 shrink-0 accent-[#0071E3] cursor-pointer"
              onChange={(e) => onToggleViewed(node.file.display_path, e.target.checked)}
            />
            <button
              type="button"
              className="flex-1 min-w-0 flex items-center justify-between gap-1 text-left cursor-pointer"
              aria-current={currentFile === node.fileIndex ? "true" : undefined}
              title={node.file.display_path}
              aria-label={`${node.name} +${node.file.additions} -${node.file.deletions}`}
              onClick={() => onSelectFile(node.fileIndex)}
            >
              <span className="flex items-center gap-1 min-w-0">
                <span className={`font-mono-code text-[10.5px] font-semibold shrink-0 ${badge.className}`}>
                  {badge.label}
                </span>
                <span
                  className={`flex min-w-0 font-mono-code text-ui-meta ${
                    node.file.viewed ? "text-[#86868B] line-through" : "text-[#1D1D1F]"
                  }`}
                >
                  <span className="truncate">{name.join("")}</span>
                  {suffix && <span className="shrink-0">{suffix}</span>}
                </span>
              </span>
              <span className="font-mono-code text-[10.5px] shrink-0 flex items-center gap-1">
                <span className="text-[#1A7F37]">+{node.file.additions}</span>
                <span className="text-[#CF222E]">-{node.file.deletions}</span>
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

function RangeDiffView({
  itemId,
  availableRevisions,
}: {
  itemId: string;
  availableRevisions: ReadonlyArray<string>;
}) {
  const defaultFrom =
    availableRevisions.length >= 2
      ? availableRevisions[availableRevisions.length - 2] ?? ""
      : availableRevisions[0] ?? "";
  const defaultTo =
    availableRevisions.length >= 1
      ? availableRevisions[availableRevisions.length - 1] ?? ""
      : "";

  const [fromRevision, setFromRevision] = useState(defaultFrom);
  const [toRevision, setToRevision] = useState(defaultTo);
  const [fromBase, setFromBase] = useState("");
  const [fromHead, setFromHead] = useState("");
  const [toBase, setToBase] = useState("");
  const [toHead, setToHead] = useState("");
  const [expandedEntry, setExpandedEntry] = useState<number | null>(null);

  useEffect(() => {
    setFromRevision(defaultFrom);
    setToRevision(defaultTo);
    setExpandedEntry(null);
  }, [defaultFrom, defaultTo, itemId]);

  const overridesKey = `${fromBase}|${fromHead}|${toBase}|${toHead}`;
  const queryEnabled = fromRevision.trim().length > 0 && toRevision.trim().length > 0;

  const rangeQuery = useQuery({
    queryKey: queryKeys.rangeDiff(itemId, fromRevision, toRevision, overridesKey),
    queryFn: () =>
      apiClient.getRangeDiff(itemId, {
        fromRevision,
        toRevision,
        fromBase,
        fromHead,
        toBase,
        toHead,
      }),
    enabled: queryEnabled,
  });

  return (
    <div className="p-4 space-y-4">
      <div className="flex flex-wrap items-center gap-2 text-[12px]">
        <GitCompare className="w-4 h-4 text-[#6E6E73]" />
        {availableRevisions.length === 1 ? (
          <span className="min-w-0 break-all">
            {tr("当前版本")} <code className="font-mono-code">{defaultTo}</code>
          </span>
        ) : availableRevisions.length > 1 && (
          <>
            <label className="text-[#6E6E73]">
              {tr("旧版本")}
              <select
                aria-label={tr("range-diff 旧版本")}
                value={fromRevision}
                onChange={(e) => setFromRevision(e.target.value)}
                className="ml-1.5 h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11.5px] outline-none"
              >
                {availableRevisions.map((rev) => (
                  <option key={rev} value={rev}>
                    {rev}
                  </option>
                ))}
              </select>
            </label>
            <span className="text-[#86868B]">→</span>
            <label className="text-[#6E6E73]">
              {tr("新版本")}
              <select
                aria-label={tr("range-diff 新版本")}
                value={toRevision}
                onChange={(e) => setToRevision(e.target.value)}
                className="ml-1.5 h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11.5px] outline-none"
              >
                {availableRevisions.map((rev) => (
                  <option key={rev} value={rev}>
                    {rev}
                  </option>
                ))}
              </select>
            </label>
          </>
        )}
      </div>

      <details className="text-[11.5px] text-[#6E6E73]">
        <summary className="cursor-pointer hover:text-[#1D1D1F] select-none">
          {tr("显式基线 / Commit 覆盖（Mailing List 可选）")}
        </summary>
        <div className="mt-2 grid grid-cols-2 sm:grid-cols-4 gap-2">
          <input
            type="text"
            value={fromBase}
            onChange={(e) => setFromBase(e.target.value)}
            placeholder="from_base SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
          <input
            type="text"
            value={fromHead}
            onChange={(e) => setFromHead(e.target.value)}
            placeholder="from_head SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
          <input
            type="text"
            value={toBase}
            onChange={(e) => setToBase(e.target.value)}
            placeholder="to_base SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
          <input
            type="text"
            value={toHead}
            onChange={(e) => setToHead(e.target.value)}
            placeholder="to_head SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
        </div>
      </details>

      {queryEnabled && fromRevision === toRevision && !fromBase && !fromHead && !toBase && !toHead && (
        <p className="text-[12px] text-[#606067]">
          {availableRevisions.length === 1
            ? tr("目前仅有一个版本。可指定基线与提交进行比较，或等待新版本。")
            : tr("新旧版本相同。请选择不同版本或指定基线与提交进行比较。")}
        </p>
      )}

      {!queryEnabled && (
        <div className="px-4 py-6 rounded-[8px] bg-white border border-black/[0.06] text-center text-[12.5px] text-[#6E6E73]">
          {tr("需要至少一个可用版本才能计算 git range-diff。")}
        </div>
      )}

      {rangeQuery.isLoading && (
        <div className="px-4 py-6 text-center text-[12.5px] text-[#86868B]">
          {tr("正在计算 git range-diff…")}
        </div>
      )}

      {rangeQuery.error instanceof Error && (
        <div
          role="alert"
          className="px-4 py-3 rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
        >
          {rangeQuery.error.message}
        </div>
      )}

      {rangeQuery.data && !rangeQuery.data.available && (
        <div
          role="status"
          aria-label={tr("range-diff 不可用")}
          className="px-4 py-4 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 text-[12.5px] text-[#8A4B00]"
        >
          <div className="font-medium">
            {formatUnavailableReason(rangeQuery.data.unavailable_reason)}
          </div>
          {rangeQuery.data.unavailable_reason === "local_repo_unset" ? (
            <p className="mt-1">{tr("请在「设置 → 仓库接入」中填写本地 Git 仓库路径。")}</p>
          ) : rangeQuery.data.unavailable_message && (
            <p className="mt-1 text-[12px] opacity-90">
              {rangeQuery.data.unavailable_message}
            </p>
          )}
        </div>
      )}

      {rangeQuery.data && rangeQuery.data.available && (
        <div className="space-y-2">
          {rangeQuery.data.entries.length === 0 ? (
            <div className="px-4 py-5 rounded-[8px] bg-white border border-black/[0.06] text-center text-[12.5px] text-[#6E6E73]">
              {tr("两个版本范围之间没有差异条目。")}
            </div>
          ) : (
            rangeQuery.data.entries.map((entry, idx) => {
              const badge = rangeStatusBadge(entry.status);
              const isOpen = expandedEntry === idx;
              return (
                <div
                  key={`${idx}-${entry.title}`}
                  className="rounded-[8px] bg-white border border-black/[0.07] overflow-hidden"
                >
                  <button
                    type="button"
                    aria-expanded={isOpen}
                    className="w-full px-3.5 py-2.5 flex items-center justify-between gap-3 text-left hover:bg-[#FAFAFC] cursor-pointer"
                    onClick={() => setExpandedEntry(isOpen ? null : idx)}
                  >
                    <div className="flex items-center gap-2 min-w-0">
                      <span
                        className={`font-mono-code text-[11px] font-semibold px-1.5 py-0.5 rounded-[4px] shrink-0 ${badge.className}`}
                      >
                        {badge.symbol} {badge.label}
                      </span>
                      <span className="font-mono-code text-[11px] text-[#86868B] shrink-0">
                        {entry.old_index ?? "-"}:{entry.old_sha?.slice(0, 7) ?? "-------"} →{" "}
                        {entry.new_index ?? "-"}:{entry.new_sha?.slice(0, 7) ?? "-------"}
                      </span>
                      <span className="text-[12.5px] font-medium text-[#1D1D1F] truncate">
                        {entry.title}
                      </span>
                    </div>
                    {isOpen ? (
                      <ChevronDown className="w-3.5 h-3.5 text-[#86868B] shrink-0" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5 text-[#86868B] shrink-0" />
                    )}
                  </button>
                  {isOpen && entry.raw_diff && (
                    <pre className="px-4 py-3 border-t border-black/[0.06] bg-[#FAFAFC] font-mono-code text-code text-[#24292F] overflow-x-auto whitespace-pre">
                      {entry.raw_diff}
                    </pre>
                  )}
                </div>
              );
            })
          )}
        </div>
      )}
    </div>
  );
}

const VIEW_MODES: ReadonlyArray<{ id: DiffViewMode; label: string }> = [
  { id: "unified", label: "Unified" },
  { id: "split", label: "Split" },
  { id: "range-diff", label: "range-diff" },
];

export function DiffTab({
  itemId,
  protocol,
  latestRevision,
  diff,
  discussion,
  navigationTargets,
  isLoading,
  errorMessage,
  activeJump,
  onClearJump,
  onToggleViewed,
  onReplyToFloor,
}: DiffTabProps) {
  const diffViewMode = useUiStore((s) => s.diffViewMode);
  const setDiffViewMode = useUiStore((s) => s.setDiffViewMode);
  const fileTreeCollapsed = useUiStore((s) => s.fileTreeCollapsed);
  const toggleFileTree = useUiStore((s) => s.toggleFileTree);
  const activePatchIndex = useUiStore((s) => s.activePatchIndex);
  const pendingExplicitNav = useUiStore((s) => s.pendingExplicitNav);
  const clearPendingExplicitNav = useUiStore((s) => s.clearPendingExplicitNav);
  const syncActivePatchIndex = useUiStore((s) => s.syncActivePatchIndex);
  const clearPendingCodeJump = useUiStore((s) => s.clearPendingCodeJump);
  const setCodeJumpNotice = useUiStore((s) => s.setCodeJumpNotice);
  const jumpToCodeAnchor = useUiStore((s) => s.jumpToCodeAnchor);
  const authenticated = useUiStore((s) => s.authenticated);
  const notifyError = useUiStore((s) => s.notifyError);
  const notifyWarning = useUiStore((s) => s.notifyWarning);

  const queryClient = useQueryClient();
  const [ensembleOpen, setEnsembleOpen] = useState(false);
  // Observe the whole pane, not the code column whose width our toggles change.
  const paneRef = useRef<HTMLElement>(null);
  const [paneWidth, setPaneWidth] = useState(Infinity);
  const [treeOverlay, setTreeOverlay] = useState(false);
  const [railOverride, setRailOverride] = useState<boolean | null>(null);
  useEffect(() => {
    const pane = paneRef.current;
    if (!pane || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry && entry.contentRect.width > 0) setPaneWidth(entry.contentRect.width);
    });
    observer.observe(pane);
    return () => observer.disconnect();
  }, []);
  // Keep two readable code columns. A manual reopen is respected until the
  // viewport crosses the breakpoint or the user leaves Split.
  useEffect(() => {
    if (diffViewMode !== "split" || !window.matchMedia) return;
    const narrow = window.matchMedia("(width < 1200px)");
    let autoCollapsed = false;
    const update = () => {
      const store = useUiStore.getState();
      if (narrow.matches && !store.drawerCollapsed) {
        autoCollapsed = true;
        store.setDrawerCollapsed(true);
      } else if (!narrow.matches && autoCollapsed) {
        autoCollapsed = false;
        store.setDrawerCollapsed(false);
      }
    };
    update();
    narrow.addEventListener("change", update);
    return () => {
      narrow.removeEventListener("change", update);
      if (autoCollapsed) useUiStore.getState().setDrawerCollapsed(false);
    };
  }, [diffViewMode]);

  const [customTreeWidth, setCustomTreeWidth] = useState<number | null>(null);
  const preferredTreeWidth = paneWidth >= 1800 ? 320 : paneWidth >= 1350 ? 280 : 248;
  const railWidth = paneWidth >= 1800 ? 380 : paneWidth >= 1350 ? 340 : 300;
  const minCodeWidth = diffViewMode === "split" ? 900 : 520;
  const minWithRail = diffViewMode === "split" ? 680 : 540;
  const compactRail = paneWidth < minWithRail + railWidth;

  const [wrapLines, setWrapLines] = useState(true);
  const [ensembleActionError, setEnsembleActionError] = useState<string | null>(
    null,
  );
  const revisionForEnsemble = diff?.revision ?? "";

  const ensembleRunsQuery = useQuery({
    queryKey: queryKeys.ensembleRuns(itemId, revisionForEnsemble || null),
    queryFn: () =>
      apiClient.listEnsembleRuns(
        itemId,
        revisionForEnsemble || undefined,
      ),
    enabled: ensembleOpen && revisionForEnsemble.length > 0,
  });

  useEffect(() => {
    setEnsembleActionError(null);
  }, [itemId, revisionForEnsemble]);

  const startEnsembleMutation = useMutation({
    mutationFn: (providers: string[]) =>
      apiClient.runEnsemble(itemId, {
        providers,
        revision: revisionForEnsemble || undefined,
      }),
    onMutate: () => setEnsembleActionError(null),
    onSuccess: (createdRun) => {
      // Immediately surface the newly accepted (202) run ID in cache so the
      // Cancel button always targets the in-flight run rather than a prior run.
      const key = queryKeys.ensembleRuns(itemId, revisionForEnsemble || null);
      queryClient.setQueryData<EnsembleRunListResponse>(key, (prev) => {
        const existingRuns = prev?.runs ?? [];
        const deduped = existingRuns.filter((r) => r.id !== createdRun.id);
        return {
          item_id: itemId,
          revision: revisionForEnsemble || undefined,
          runs: [createdRun, ...deduped],
        };
      });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.ensembleRuns(itemId),
      });
    },
    onError: (err) => {
      setEnsembleActionError(
        err instanceof Error ? err.message : tr("聚合评审启动失败"),
      );
    },
  });

  const cancelEnsembleMutation = useMutation({
    mutationFn: (runId: string) => apiClient.cancelEnsembleRun(runId),
    onMutate: () => setEnsembleActionError(null),
    onSuccess: () => {
      void queryClient.invalidateQueries({
        queryKey: queryKeys.ensembleRuns(itemId),
      });
    },
    onError: (err) => {
      setEnsembleActionError(
        err instanceof Error ? err.message : tr("取消聚合评审失败"),
      );
    },
  });

  const decisionEnsembleMutation = useMutation({
    mutationFn: (event: EnsembleAdoptionEvent) =>
      apiClient.recordEnsembleClusterDecision(event.runId, event.clusterId, {
        decision: event.decision,
        stance: event.stance,
      }),
    onMutate: () => setEnsembleActionError(null),
    onError: (err) => {
      setEnsembleActionError(
        err instanceof Error ? err.message : tr("记录采纳/退回决策失败"),
      );
    },
  });

  const ensembleRuns = ensembleRunsQuery.data?.runs ?? [];
  const latestEnsembleClusterCount =
    ensembleRuns[0]?.result?.clusters.length ?? 0;

  const [collapsedDirs, setCollapsedDirs] = useState<Set<string>>(new Set());
  // Tracks explicit user collapse/expand overrides relative to `file.viewed`.
  const [manualCollapse, setManualCollapse] = useState<Record<number, boolean>>({});
  const [expandedByHunk, setExpandedByHunk] = useState<Record<string, HunkExpandedContext>>({});
  const [loadingContextKeys, setLoadingContextKeys] = useState<Set<string>>(new Set());
  const [pendingTreeScroll, setPendingTreeScroll] = useState<{
    fileIndex: number;
    nonce: number;
  } | null>(null);

  const scrollParentRef = useRef<HTMLDivElement | null>(null);
  const diffStageRef = useRef<HTMLDivElement | null>(null);
  const treeRef = useRef<HTMLElement>(null);
  const treeButtonRef = useRef<HTMLButtonElement>(null);
  const railButtonRef = useRef<HTMLButtonElement>(null);
  const marginRailRef = useRef<HTMLElement | null>(null);
  const marginCardElsRef = useRef<Map<string, HTMLElement>>(new Map());
  const lineRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const treeScrollNonceRef = useRef(1);
  const revision = diff?.revision ?? "";
  const scopeKey = `${itemId}:${revision}`;

  const [composer, setComposer] = useState<ActiveLineComposer | null>(null);
  // Keep typed composer body separate from anchor state so keystrokes never
  // re-run `flattenDiffRows` or `clusterMarginCards`.
  const [composerBody, setComposerBody] = useState<string>("");
  const [activeMarginCardId, setActiveMarginCardId] = useState<string | null>(null);
  const [cardTops, setCardTops] = useState<Record<string, number>>({});
  const [connectorPaths, setConnectorPaths] = useState<MarginConnectorPath[]>([]);
  const hasVisibleCards = Object.keys(cardTops).length > 0;
  const railVisible = railOverride ?? (!compactRail && hasVisibleCards);
  // Give the visible discussion priority over a docked tree. Do not mutate
  // the user's explicit collapse setting when borrowing that space.
  const dockedRail = railVisible && !compactRail;
  const treeBudget = paneWidth - (dockedRail ? minWithRail + railWidth : minCodeWidth);
  const compactTree = treeBudget < 224;
  const maxTreeWidth = Math.max(224, Math.min(480, treeBudget));
  const treeWidth = compactTree ? preferredTreeWidth
    : Math.min(customTreeWidth ?? preferredTreeWidth, maxTreeWidth);
  const treeVisible = compactTree ? treeOverlay : !fileTreeCollapsed;
  useEffect(() => {
    setTreeOverlay(false);
    setRailOverride(null);
  }, [compactRail, diffViewMode]);
  useEffect(() => {
    if (!compactTree) setTreeOverlay(false);
  }, [compactTree]);
  const [railMinHeight, setRailMinHeight] = useState<number>(260);

  const drafts = useMarginStore((s) => s.draftsByScope[scopeKey] ?? EMPTY_DRAFTS);
  const editingDrafts = useMarginStore(
    (s) => s.editingDraftsByScope[scopeKey] ?? EMPTY_EDITS,
  );
  const adoptedIds = useMarginStore(
    (s) => s.adoptedSuggestionIdsByScope[scopeKey] ?? EMPTY_IDS,
  );
  const dismissedIds = useMarginStore(
    (s) => s.dismissedSuggestionIdsByScope[scopeKey] ?? EMPTY_IDS,
  );
  const saveDraft = useMarginStore((s) => s.saveDraft);
  const deleteDraft = useMarginStore((s) => s.deleteDraft);
  const adoptSuggestion = useMarginStore((s) => s.adoptSuggestion);
  const returnDraftToMargin = useMarginStore((s) => s.returnDraftToMargin);
  const dismissSuggestion = useMarginStore((s) => s.dismissSuggestion);
  const startEditingDraft = useMarginStore((s) => s.startEditingDraft);
  const updateEditingDraft = useMarginStore((s) => s.updateEditingDraft);
  const cancelEditingDraft = useMarginStore((s) => s.cancelEditingDraft);
  const hydrateServerDrafts = useMarginStore((s) => s.hydrateServerDrafts);

  const draftQueryKey = useMemo(() => queryKeys.itemDraft(itemId), [itemId]);
  const prDraftQuery = useQuery({
    queryKey: draftQueryKey,
    queryFn: () => apiClient.getReplyDraft(itemId),
    enabled: protocol === "github_pr" && authenticated && itemId.length > 0,
    retry: false,
  });

  // Hydrate daemon-persisted PR inline drafts into `marginStore` so another
  // client immediately sees saved comments on Changes without opening Reply.
  useEffect(() => {
    if (protocol !== "github_pr" || revision.length === 0) {
      return;
    }
    const saved = prDraftQuery.data?.draft;
    if (!saved) {
      return;
    }
    if (
      saved.target_revision &&
      saved.target_revision.length > 0 &&
      saved.target_revision !== revision
    ) {
      return;
    }
    const mapped = saved.inline_comments.map((c, idx) =>
      inlineCommentToMarginDraft(c, itemId, revision, saved.updated_at, idx),
    );
    hydrateServerDrafts(scopeKey, mapped, saved.dismissed_inline_ids);
  }, [
    hydrateServerDrafts,
    itemId,
    prDraftQuery.data?.draft,
    protocol,
    revision,
    scopeKey,
  ]);

  const persistPrDraftMutation = useCallback(
    (mutation: PrInlineDraftMutation) => {
      if (!authenticated || revision.length === 0) {
        return;
      }
      const mlDraftsSnapshot =
        protocol === "mailing_list"
          ? [...(useMarginStore.getState().draftsByScope[scopeKey] ?? [])]
          : null;
      void enqueueDraftOperation(itemId, async () => {
        try {
          const current = await apiClient.getReplyDraft(itemId);
          const merged =
            protocol === "mailing_list"
              ? buildMailingListInlineDraftSavePayload({
                  existing: current.draft,
                  diff,
                  revision,
                  marginDrafts: mlDraftsSnapshot ?? [],
                  mutation,
                })
              : mergePrInlineDraftMutation({
                  existing: current.draft,
                  revision,
                  mutation,
                });
          if (merged.skippedReason === "stale_revision") {
            notifyWarning(tr("草稿基于旧版本，请先在「回信」页迁移草稿后再同步行间评论。"));
            return;
          }
          const saved = await apiClient.saveReplyDraft(itemId, merged.payload);
          reconcileSavedDraftSnapshot(itemId, merged.payload);
          queryClient.setQueryData(draftQueryKey, { draft: saved.draft });
          void queryClient.invalidateQueries({ queryKey: draftQueryKey });
        } catch (err) {
          notifyError(
            err instanceof Error ? err.message : tr("同步行间评论草稿失败"),
          );
        }
      });
    },
    [
      authenticated,
      diff,
      draftQueryKey,
      itemId,
      notifyError,
      notifyWarning,
      protocol,
      queryClient,
      revision,
      scopeKey,
    ],
  );

  const mountedRef = useRef(true);
  const scopeKeyRef = useRef(scopeKey);
  const contextReqGenRef = useRef<Map<string, number>>(new Map());
  const lastExpandedJumpNonceRef = useRef<number | null>(null);
  const lastScrolledJumpNonceRef = useRef<number | null>(null);
  const visibleJumpRef = useRef<number | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    scopeKeyRef.current = scopeKey;
    contextReqGenRef.current.clear();
    lastExpandedJumpNonceRef.current = null;
    lastScrolledJumpNonceRef.current = null;
    visibleJumpRef.current = null;
    setPendingTreeScroll(null);
    setManualCollapse({});
    setExpandedByHunk({});
    setLoadingContextKeys(new Set());
    setComposer(null);
    setComposerBody("");
    setActiveMarginCardId(null);
    setCardTops({});
    setConnectorPaths([]);
  }, [scopeKey]);

  const files = useMemo(() => diff?.files ?? [], [diff?.files]);
  const filePaths = useMemo(
    () => files.map((file) => file.display_path),
    [files],
  );
  const shikiBatch = useShikiBatchHighlighter(filePaths);
  const hunkTokensByKey = useMemo(() => {
    const out = new Map<string, ReadonlyArray<ReadonlyArray<HighlightToken>>>();
    for (let fIdx = 0; fIdx < files.length; fIdx += 1) {
      const file = files[fIdx];
      if (!file || file.status === "binary") {
        continue;
      }
      for (let hIdx = 0; hIdx < file.hunks.length; hIdx += 1) {
        const hunk = file.hunks[hIdx];
        if (!hunk) {
          continue;
        }
        out.set(
          `hunk:${fIdx}:${hIdx}`,
          shikiBatch.tokenizeBlock(
            file.display_path,
            hunk.lines.map((line) => line.content),
          ),
        );
      }
    }
    return out;
  }, [files, shikiBatch]);
  const expandedTokensByKey = useMemo(() => {
    const out = new Map<string, ReadonlyArray<ReadonlyArray<HighlightToken>>>();
    for (const [ctxKey, ctx] of Object.entries(expandedByHunk)) {
      const fIdxStr = ctxKey.split(":")[0];
      const fIdx = fIdxStr !== undefined ? Number.parseInt(fIdxStr, 10) : -1;
      const file = Number.isInteger(fIdx) ? files[fIdx] : undefined;
      if (!file) {
        continue;
      }
      if (ctx.topLines.length > 0) {
        out.set(
          `ctx-top:${ctxKey}`,
          shikiBatch.tokenizeBlock(
            file.display_path,
            ctx.topLines.map((line) => line.content),
          ),
        );
      }
      if (ctx.bottomLines.length > 0) {
        out.set(
          `ctx-bot:${ctxKey}`,
          shikiBatch.tokenizeBlock(
            file.display_path,
            ctx.bottomLines.map((line) => line.content),
          ),
        );
      }
    }
    return out;
  }, [expandedByHunk, files, shikiBatch]);
  const treeNodes = useMemo(() => buildFileDirectoryTree(files), [files]);

  const collapsedFileIndices = useMemo(() => {
    const out = new Set<number>();
    for (let i = 0; i < files.length; i += 1) {
      const file = files[i];
      if (!file) {
        continue;
      }
      const override = manualCollapse[i];
      if (override !== undefined ? override : file.viewed) {
        out.add(i);
      }
    }
    return out;
  }, [files, manualCollapse]);

  const jumpResolution = useMemo(
    () => (activeJump ? resolveDiffAnchor(diff, activeJump.anchor) : null),
    [activeJump, diff],
  );

  // Auto-expand the target file once per deep-link jump nonce so manual
  // collapse afterward is respected instead of being forced open again.
  useEffect(() => {
    if (!activeJump) {
      return;
    }
    if (
      (jumpResolution?.status === "matched" ||
        jumpResolution?.status === "missing_line") &&
      lastExpandedJumpNonceRef.current !== activeJump.nonce
    ) {
      lastExpandedJumpNonceRef.current = activeJump.nonce;
      if (activeJump.anchor.suggestionId) setRailOverride(true);
      setManualCollapse((prev) =>
        prev[jumpResolution.fileIndex] === false
          ? prev
          : { ...prev, [jumpResolution.fileIndex]: false },
      );
    }
  }, [activeJump, jumpResolution]);

  const flashingLineSet = useMemo(() => {
    if (jumpResolution?.status !== "matched") {
      return new Set<string>();
    }
    return new Set(jumpResolution.lineKeys);
  }, [jumpResolution]);

  const flatMode = diffViewMode === "split" ? "split" : "unified";

  const inlineByLineKey = useMemo(() => {
    const map = new Map<string, InlineAnnotationSlot>();
    if (files.length === 0) {
      return map;
    }
    for (const draft of drafts) {
      if (draft.itemId !== itemId || draft.revision !== revision) {
        continue;
      }
      const lk = findLineKeyForFileRangeEnd(
        files,
        draft.filePath,
        draft.side,
        draft.endLine,
        draft.patchIndex,
        draft.messageId,
      );
      if (!lk) {
        continue;
      }
      const existing = map.get(lk) ?? { drafts: [], hasComposer: false };
      existing.drafts.push(draft);
      map.set(lk, existing);
    }
    if (composer) {
      const lk = findLineKeyForFileRangeEnd(
        files,
        composer.filePath,
        composer.side,
        composer.endLine,
        composer.patchIndex,
        composer.messageId,
      );
      if (lk) {
        const existing = map.get(lk) ?? { drafts: [], hasComposer: false };
        existing.hasComposer = true;
        map.set(lk, existing);
      }
    }
    return map;
  }, [composer, drafts, files, itemId, revision]);

  const flattened = useMemo(
    () =>
      flattenDiffRows(
        files,
        flatMode,
        collapsedFileIndices,
        expandedByHunk,
        loadingContextKeys,
        inlineByLineKey,
      ),
    [
      files,
      flatMode,
      collapsedFileIndices,
      expandedByHunk,
      loadingContextKeys,
      inlineByLineKey,
    ],
  );

  const suggestionsKey = queryKeys.agentSuggestions(itemId, revision);
  const agentSuggestionsQuery = useQuery({
    queryKey: suggestionsKey,
    queryFn: () => apiClient.listAgentSuggestions(itemId, revision),
    enabled: authenticated && itemId.length > 0 && revision.length > 0,
  });

  // Render only real pending findings returned by the daemon review API — never
  // inject simulated local fixtures before a review has actually run.
  const { inSession } = useAgentConversation(itemId, revision, agentSuggestionsQuery.data?.active_runs);
  const aiSuggestions = useMemo(() => {
    const comments = agentSuggestionsQuery.data?.comments ?? [];
    return comments
      .filter((comment) => comment.status === "open" && inSession(comment))
      .map(agentCommentToMarginSuggestion);
  }, [agentSuggestionsQuery.data?.comments, inSession]);
  const adoptedIdSet = useMemo(() => new Set(adoptedIds), [adoptedIds]);
  const dismissedIdSet = useMemo(() => new Set(dismissedIds), [dismissedIds]);

  const marginCards = useMemo(() => {
    if (diffViewMode === "range-diff") {
      return [];
    }
    return clusterMarginCards(
      diff,
      flattened,
      discussion,
      aiSuggestions,
      adoptedIdSet,
      dismissedIdSet,
    );
  }, [
    adoptedIdSet,
    aiSuggestions,
    diff,
    diffViewMode,
    discussion,
    dismissedIdSet,
    flattened,
  ]);

  const overlayVisible = treeOverlay || (compactRail && railVisible && marginCards.length > 0);
  const closeOverlay = useCallback(() => {
    (treeOverlay ? treeButtonRef : railButtonRef).current?.focus({ preventScroll: true });
    setTreeOverlay(false);
    if (!treeOverlay) setRailOverride(false);
  }, [treeOverlay]);
  useEffect(() => {
    if (!overlayVisible) return;
    const panel = (treeOverlay ? treeRef : marginRailRef).current;
    panel?.focus({ preventScroll: true });
    const dismiss = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) closeOverlay();
    };
    window.addEventListener("keydown", dismiss);
    return () => window.removeEventListener("keydown", dismiss);
  }, [overlayVisible, closeOverlay, treeOverlay]);

  const marginCardByLineKey = useMemo(() => {
    const map = new Map<string, (typeof marginCards)[number]>();
    for (const card of marginCards) {
      map.set(card.lineKey, card);
    }
    return map;
  }, [marginCards]);

  const virtualizer = useVirtualizer({
    count: flattened.rows.length,
    // Let the last line scroll above the compact composer without resizing
    // the code viewport when the transcript opens or closes.
    paddingEnd: 76,
    getScrollElement: () => scrollParentRef.current,
    estimateSize: (index) => {
      const row = flattened.rows[index];
      if (!row) {
        return 24;
      }
      switch (row.kind) {
        case "file_header":
          return 38;
        case "hunk_header":
        case "expand_control":
          return 28;
        case "context_notice":
        case "binary_notice":
          return 34;
        case "inline_draft":
          return 116;
        case "inline_composer":
          return 156;
        default:
          return 22;
      }
    },
    measureElement: (element, _entry, instance) => {
      const height = element.getBoundingClientRect().height;
      if (height > 0) {
        return height;
      }
      const idxAttr = element.getAttribute("data-index");
      const idx = idxAttr !== null ? Number.parseInt(idxAttr, 10) : 0;
      return instance.options.estimateSize(Number.isNaN(idx) ? 0 : idx);
    },
    overscan: 12,
    initialRect: { width: 1000, height: 800 },
  });

  const trackVisibleJump = () => {
    if (!activeJump || jumpResolution?.status !== "matched") return;
    const line = lineRefs.current.get(jumpResolution.primaryLineKey)?.getBoundingClientRect();
    const code = scrollParentRef.current?.getBoundingClientRect();
    visibleJumpRef.current =
      line && code && line.bottom >= code.top && line.top <= code.bottom ? activeJump.nonce : null;
  };

  // Rewrapping and pairing rows change the offset of a visible anchor. Preserve
  // it during a layout change, but never pull the reader back after scrolling away.
  useEffect(() => {
    if (visibleJumpRef.current === lastScrolledJumpNonceRef.current) {
      lastScrolledJumpNonceRef.current = null;
    }
    virtualizer.measure();
  }, [virtualizer, wrapLines, diffViewMode, treeVisible, treeWidth, railVisible, paneWidth]);

  // Scroll the virtualizer ONCE per deep-link jump nonce after the target row
  // is present in `flattened` (post auto-expand), so later collapse/viewed
  // toggles never snap back to an old anchor.
  useEffect(() => {
    if (
      diffViewMode === "range-diff" ||
      !activeJump ||
      jumpResolution?.status !== "matched" ||
      lastScrolledJumpNonceRef.current === activeJump.nonce
    ) {
      return;
    }
    const rowIdx = flattened.lineKeyToRowIndex.get(jumpResolution.primaryLineKey);
    if (rowIdx === undefined) {
      return;
    }
    lastScrolledJumpNonceRef.current = activeJump.nonce;
    visibleJumpRef.current = activeJump.nonce;
    virtualizer.scrollToIndex(rowIdx, { align: "center" });
    const el = lineRefs.current.get(jumpResolution.primaryLineKey);
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "center" });
    }
  }, [
    activeJump, diffViewMode, flattened.lineKeyToRowIndex, jumpResolution,
    virtualizer, wrapLines, treeVisible, treeWidth, railVisible, paneWidth,
  ]);

  // The code viewport and the discussion rail scroll independently. A long
  // thread can push a finding below the fold even if its line is centered.
  const revealedSuggestion = useRef<{ nonce: number; until: number } | null>(null);
  useEffect(() => {
    const rail = marginRailRef.current;
    if (!rail || !railVisible || !activeJump?.anchor.suggestionId ||
        jumpResolution?.status !== "matched") return;
    // Measurements settle across several renders as threads and virtual rows
    // load. Allow a brief correction without pinning subsequent manual scrolls.
    const revealed = revealedSuggestion.current;
    if (revealed?.nonce === activeJump.nonce && performance.now() > revealed.until) return;
    const frame = requestAnimationFrame(() => {
      const code = scrollParentRef.current;
      const line = lineRefs.current.get(jumpResolution.primaryLineKey)?.getBoundingClientRect();
      if (!code || !line || !line.height) return;
      if (revealed?.nonce !== activeJump.nonce) {
        revealedSuggestion.current = { nonce: activeJump.nonce, until: performance.now() + 500 };
      }
      // Wrapped rows can shift the anchor outside the virtual viewport before
      // the rail even mounts its card. Correct using the measured line.
      const viewport = code.getBoundingClientRect();
      if (line.bottom < viewport.top || line.top > viewport.bottom) {
        code.scrollTop += line.top - viewport.top - (viewport.height - line.height) / 2;
        return;
      }
      const target = Array.from(rail.querySelectorAll<HTMLElement>("[data-ai-suggestion-id]"))
        .find(el => el.dataset.aiSuggestionId === activeJump.anchor.suggestionId);
      if (!target) return;
      const rect = target.getBoundingClientRect();
      const bounds = rail.getBoundingClientRect();
      if (!rect.height || !bounds.height) return;
      if (rect.top >= bounds.top && rect.bottom <= bounds.bottom) {
        return;
      }
      rail.scrollTop += rect.top - bounds.top - Math.max(8, (bounds.height - rect.height) / 2);
    });
    return () => cancelAnimationFrame(frame);
  }, [activeJump, jumpResolution, railVisible, cardTops, railMinHeight]);

  // Consume one-shot explicit `[` / `]` navigation requests: auto-expand if
  // collapsed (keeping the request until the expanded render commits), then
  // clear the request and scroll directly to the target file header.
  useEffect(() => {
    if (!pendingExplicitNav) {
      return;
    }
    if (pendingExplicitNav.itemId !== null && pendingExplicitNav.itemId !== itemId) {
      clearPendingExplicitNav();
      return;
    }
    if (diffViewMode === "range-diff") {
      setDiffViewMode(useUiStore.getState().lastCodeViewMode);
      return;
    }
    if (isLoading || !diff) {
      return;
    }
    if (navigationTargets.length === 0 || files.length === 0) {
      clearPendingExplicitNav();
      return;
    }
    const clampedIdx = Math.min(
      pendingExplicitNav.patchIndex,
      navigationTargets.length - 1,
    );
    const target = navigationTargets[clampedIdx];
    if (!target) {
      clearPendingExplicitNav();
      return;
    }
    const targetFileIdx = matchFileIndexForTarget(files, target);
    if (targetFileIdx < 0) {
      clearPendingExplicitNav();
      return;
    }
    if (collapsedFileIndices.has(targetFileIdx)) {
      setManualCollapse((prev) =>
        prev[targetFileIdx] === false ? prev : { ...prev, [targetFileIdx]: false },
      );
      return;
    }
    const rowIdx = flattened.fileIndexToRowIndex.get(targetFileIdx);
    clearPendingExplicitNav();
    if (rowIdx !== undefined) {
      virtualizer.scrollToIndex(rowIdx, { align: "start" });
    }
  }, [
    clearPendingExplicitNav,
    collapsedFileIndices,
    diff,
    diffViewMode,
    files,
    flattened.fileIndexToRowIndex,
    isLoading,
    itemId,
    navigationTargets,
    pendingExplicitNav,
    setDiffViewMode,
    virtualizer,
  ]);

  useEffect(() => {
    if (!pendingTreeScroll || diffViewMode === "range-diff") {
      return;
    }
    const { fileIndex } = pendingTreeScroll;
    if (collapsedFileIndices.has(fileIndex)) {
      setManualCollapse((prev) =>
        prev[fileIndex] === false ? prev : { ...prev, [fileIndex]: false },
      );
      return;
    }
    const rowIdx = flattened.fileIndexToRowIndex.get(fileIndex);
    setPendingTreeScroll(null);
    if (rowIdx !== undefined) {
      virtualizer.scrollToIndex(rowIdx, { align: "start" });
    }
  }, [
    collapsedFileIndices,
    diffViewMode,
    flattened.fileIndexToRowIndex,
    pendingTreeScroll,
    virtualizer,
  ]);

  const handleToggleDir = (path: string) => {
    setCollapsedDirs((prev) => {
      const next = new Set(prev);
      if (next.has(path)) {
        next.delete(path);
      } else {
        next.add(path);
      }
      return next;
    });
  };

  const handleToggleFileCollapse = (fileIndex: number) => {
    setManualCollapse((prev) => ({
      ...prev,
      [fileIndex]: !collapsedFileIndices.has(fileIndex),
    }));
  };

  const handleSelectFile = (fileIndex: number) => {
    setPickedFile(fileIndex);
    clearPendingExplicitNav();
    clearPendingCodeJump();
    setCodeJumpNotice(null);
    const file = files[fileIndex];
    if (file) {
      const navIdx = matchNavIndexForFile(navigationTargets, file);
      if (navIdx >= 0) {
        syncActivePatchIndex(navIdx);
      }
    }
    if (collapsedFileIndices.has(fileIndex)) {
      setPendingTreeScroll({ fileIndex, nonce: treeScrollNonceRef.current++ });
      setManualCollapse((prev) =>
        prev[fileIndex] === false ? prev : { ...prev, [fileIndex]: false },
      );
      return;
    }
    setPendingTreeScroll(null);
    const rowIdx = flattened.fileIndexToRowIndex.get(fileIndex);
    if (rowIdx !== undefined) {
      virtualizer.scrollToIndex(rowIdx, { align: "start" });
    }
  };

  const handleExpandContext = useCallback(
    async (row: Extract<VirtualDiffRow, { kind: "expand_control" }>) => {
      if (!diff || row.maxLines <= 0) {
        return;
      }
      const ctxKey = hunkContextKey(row.fileIndex, row.hunkIndex);
      const loadKey = `${ctxKey}:${row.direction}`;
      if (row.loading || loadingContextKeys.has(loadKey)) {
        return;
      }

      const capturedScope = scopeKey;
      const gen = (contextReqGenRef.current.get(loadKey) ?? 0) + 1;
      contextReqGenRef.current.set(loadKey, gen);
      const isCurrent = () =>
        mountedRef.current &&
        scopeKeyRef.current === capturedScope &&
        contextReqGenRef.current.get(loadKey) === gen;

      setLoadingContextKeys((prev) => new Set(prev).add(loadKey));
      try {
        const resp = await apiClient.expandDiffContext(itemId, {
          revision: diff.revision,
          filePath: row.file.display_path,
          side: row.file.status === "deleted" ? "old" : "new",
          direction: row.direction,
          startLine: row.direction === "down" ? row.anchorLine : undefined,
          endLine: row.direction === "up" ? row.anchorLine : undefined,
          lines: row.maxLines,
          messageId: row.file.message_id,
          patchIndex: row.file.patch_index,
        });

        if (!isCurrent()) {
          return;
        }

        setExpandedByHunk((prev) => {
          const existing: HunkExpandedContext = prev[ctxKey] ?? {
            topLines: [],
            bottomLines: [],
            topHasMore: true,
            bottomHasMore: true,
          };

          if (!resp.available) {
            const msg = resp.unavailable_message
              ? `${formatUnavailableReason(resp.unavailable_reason)}：${resp.unavailable_message}`
              : formatUnavailableReason(resp.unavailable_reason);
            return {
              ...prev,
              [ctxKey]:
                row.direction === "up"
                  ? { ...existing, topHasMore: false, topError: msg }
                  : { ...existing, bottomHasMore: false, bottomError: msg },
            };
          }

          const clipped = resp.lines.filter(
            (l) =>
              l.line_number >= row.minLine &&
              (row.maxLine === undefined || l.line_number <= row.maxLine),
          );

          if (row.direction === "up") {
            const existingNums = new Set(existing.topLines.map((l) => l.line_number));
            const merged = [
              ...clipped.filter((l) => !existingNums.has(l.line_number)),
              ...existing.topLines,
            ].sort((a, b) => a.line_number - b.line_number);
            const topHasMore =
              resp.has_more &&
              (merged[0]?.line_number ?? row.anchorLine + 1) > row.minLine;
            return {
              ...prev,
              [ctxKey]: {
                ...existing,
                topLines: merged,
                topHasMore,
                topError: undefined,
              },
            };
          }

          const existingNums = new Set(existing.bottomLines.map((l) => l.line_number));
          const merged = [
            ...existing.bottomLines,
            ...clipped.filter((l) => !existingNums.has(l.line_number)),
          ].sort((a, b) => a.line_number - b.line_number);
          const bottomHasMore =
            resp.has_more &&
            (row.maxLine === undefined ||
              (merged[merged.length - 1]?.line_number ?? row.anchorLine - 1) <
                row.maxLine);
          return {
            ...prev,
            [ctxKey]: {
              ...existing,
              bottomLines: merged,
              bottomHasMore,
              bottomError: undefined,
            },
          };
        });
      } catch (err) {
        if (!isCurrent()) {
          return;
        }
        const msg = err instanceof Error ? err.message : tr("上下文展开请求失败");
        setExpandedByHunk((prev) => {
          const existing: HunkExpandedContext = prev[ctxKey] ?? {
            topLines: [],
            bottomLines: [],
            topHasMore: true,
            bottomHasMore: true,
          };
          return {
            ...prev,
            [ctxKey]:
              row.direction === "up"
                ? { ...existing, topError: msg }
                : { ...existing, bottomError: msg },
          };
        });
      } finally {
        if (isCurrent()) {
          setLoadingContextKeys((prev) => {
            const next = new Set(prev);
            next.delete(loadKey);
            return next;
          });
        }
      }
    },
    [diff, itemId, loadingContextKeys, scopeKey],
  );

  const virtualItems = virtualizer.getVirtualItems();
  const virtualTotalSize = virtualizer.getTotalSize();
  const useFallbackRender = virtualItems.length === 0 && flattened.rows.length > 0;
  const fallbackWindow = useMemo(() => {
    if (!useFallbackRender) {
      return { start: 0, end: 0 };
    }
    const center =
      jumpResolution?.status === "matched"
        ? (flattened.lineKeyToRowIndex.get(jumpResolution.primaryLineKey) ?? 0)
        : 0;
    const half = Math.floor(FALLBACK_WINDOW_SIZE / 2);
    const start = Math.max(
      0,
      Math.min(flattened.rows.length - FALLBACK_WINDOW_SIZE, center - half),
    );
    const end = Math.min(flattened.rows.length, start + FALLBACK_WINDOW_SIZE);
    return { start, end };
  }, [flattened.lineKeyToRowIndex, flattened.rows.length, jumpResolution, useFallbackRender]);

  const virtualItemRangeKey =
    virtualItems.length > 0
      ? `${virtualItems[0]!.index}:${virtualItems[virtualItems.length - 1]!.index}:${virtualTotalSize}`
      : `fb:${fallbackWindow.start}:${fallbackWindow.end}`;

  const recomputeMarginLayout = useCallback(() => {
    if (diffViewMode === "range-diff" || marginCards.length === 0) {
      setCardTops({});
      setConnectorPaths([]);
      setRailMinHeight(260);
      return;
    }

    const stageEl = diffStageRef.current;
    const codeEl = scrollParentRef.current;
    const railEl = marginRailRef.current;
    const stageRect = stageEl?.getBoundingClientRect();
    const codeRect = codeEl?.getBoundingClientRect();
    const railRect = railEl?.getBoundingClientRect();
    const hasRealRects = Boolean(
      stageRect && codeRect && railRect && stageRect.width > 0 && codeRect.width > 0,
    );
    const scrollTop = codeEl?.scrollTop ?? 0;
    const currentVirtualItems = virtualizer.getVirtualItems();
    const virtualByIndex = new Map(currentVirtualItems.map((vi) => [vi.index, vi]));
    const hasVirtualViewport = currentVirtualItems.length > 0;

    const layoutInputs: Array<{
      id: string;
      anchorY: number;
      cardHeight: number;
      severity: "high" | "note";
      rowOrder: number;
    }> = [];

    for (const card of marginCards) {
      const lineEl = lineRefs.current.get(card.lineKey);
      const lineRect = lineEl?.getBoundingClientRect();
      let anchorY: number | null = null;

      if (hasRealRects && stageRect && codeRect && lineRect && lineRect.height > 0) {
        // Cull anchors scrolled outside the real code viewport so unmounted or
        // clipped rows never emit phantom top-edge connectors.
        if (lineRect.bottom >= codeRect.top && lineRect.top <= codeRect.bottom) {
          anchorY = lineRect.top - stageRect.top + lineRect.height / 2;
        }
      } else if (hasVirtualViewport) {
        const vi = virtualByIndex.get(card.rowIndex);
        if (vi) {
          const viewportHeight =
            codeEl && codeEl.clientHeight > 0 ? codeEl.clientHeight : 800;
          const relativeMidY = vi.start - scrollTop + vi.size / 2;
          if (relativeMidY + vi.size >= 0 && relativeMidY - vi.size <= viewportHeight) {
            anchorY = Math.max(0, relativeMidY);
          }
        }
      } else if (
        card.rowIndex >= fallbackWindow.start &&
        card.rowIndex < fallbackWindow.end
      ) {
        anchorY = Math.max(12, (card.rowIndex - fallbackWindow.start) * 22 + 11);
      }

      if (anchorY === null) {
        continue;
      }

      const cardEl = marginCardElsRef.current.get(card.id);
      const measuredHeight = cardEl?.getBoundingClientRect().height ?? 0;
      const estimatedHeight =
        44 +
        card.threadNodes.length * 64 +
        card.suggestions.length * 124;
      const cardHeight = measuredHeight > 0 ? measuredHeight : estimatedHeight;

      layoutInputs.push({
        id: card.id,
        anchorY,
        cardHeight,
        severity: card.highestSeverity,
        rowOrder: card.rowIndex,
      });
    }

    const placements = computeNonCrossingMarginLayout(layoutInputs, {
      gap: 12,
      anchorOffset: 26,
      connectorOffset: 22,
      minTop: 8,
    });

    const nextTops: Record<string, number> = {};
    let bottomEdge = 260;
    for (const p of placements) {
      nextTops[p.id] = p.cardTop;
      bottomEdge = Math.max(bottomEdge, p.cardTop + p.cardHeight + 16);
    }

    const railScrollTop = railEl?.scrollTop ?? 0;
    const x1 =
      hasRealRects && stageRect && codeRect
        ? codeRect.right - stageRect.left
        : 600;
    const x2 =
      hasRealRects && stageRect && railRect
        ? railRect.left - stageRect.left + 8
        : 624;

    const connectorPlacements =
      railScrollTop > 0
        ? placements.map((p) => ({
            ...p,
            connectorEndY: p.connectorEndY - railScrollTop,
          }))
        : placements;

    setCardTops(nextTops);
    setRailMinHeight(bottomEdge);
    setConnectorPaths(buildBezierConnectorPaths(connectorPlacements, x1, x2));
  }, [diffViewMode, fallbackWindow.end, fallbackWindow.start, marginCards, virtualizer]);

  useEffect(() => {
    recomputeMarginLayout();
    const raf = requestAnimationFrame(recomputeMarginLayout);
    const codeEl = scrollParentRef.current;
    const railEl = marginRailRef.current;
    const onScrollOrResize = () => {
      recomputeMarginLayout();
      requestAnimationFrame(recomputeMarginLayout);
    };
    if (codeEl) {
      codeEl.addEventListener("scroll", onScrollOrResize, { passive: true });
    }
    if (railEl) {
      railEl.addEventListener("scroll", onScrollOrResize, { passive: true });
    }
    window.addEventListener("resize", onScrollOrResize);
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined" && diffStageRef.current) {
      ro = new ResizeObserver(onScrollOrResize);
      ro.observe(diffStageRef.current);
    }
    return () => {
      cancelAnimationFrame(raf);
      if (codeEl) {
        codeEl.removeEventListener("scroll", onScrollOrResize);
      }
      if (railEl) {
        railEl.removeEventListener("scroll", onScrollOrResize);
      }
      window.removeEventListener("resize", onScrollOrResize);
      ro?.disconnect();
    };
  }, [
    treeVisible,
    treeWidth,
    railVisible,
    paneWidth,
    flattened.rows.length,
    marginCards.length,
    recomputeMarginLayout,
    virtualItemRangeKey,
  ]);

  const handleMeasureMarginCard = useCallback(
    (cardId: string, el: HTMLElement | null) => {
      if (el) {
        marginCardElsRef.current.set(cardId, el);
      } else {
        marginCardElsRef.current.delete(cardId);
      }
    },
    [],
  );

  const handleOpenOrExtendLineComment = useCallback(
    (
      target: {
        fileIndex: number;
        hunkIndex: number;
        line: DiffFileDto["hunks"][number]["lines"][number];
        side?: "old" | "new";
      },
      extendWithShift: boolean,
    ) => {
      const file = files[target.fileIndex];
      if (!file || !diff) {
        return;
      }

      if (extendWithShift && composer) {
        // When extending an active composer with Shift+Click, strictly honor
        // the composer's own side (so context lines map to `old_line` for `old`
        // and `new_line` for `new`). Ignore invalid cross-file/cross-hunk/cross-side
        // clicks without clearing typed text or resetting the anchor.
        if (
          target.fileIndex !== composer.fileIndex ||
          target.hunkIndex !== composer.hunkIndex
        ) {
          return;
        }
        const sideLineNo =
          composer.side === "old" ? target.line.old_line : target.line.new_line;
        if (sideLineNo === undefined) {
          return;
        }
        setComposer((prev) =>
          prev
            ? {
                ...prev,
                startLine: Math.min(prev.anchorLine, sideLineNo),
                endLine: Math.max(prev.anchorLine, sideLineNo),
              }
            : null,
        );
        return;
      }

      const side: "old" | "new" =
        target.side ?? (target.line.kind === "deletion" ? "old" : "new");
      const lineNo =
        side === "old"
          ? target.line.old_line
          : target.line.new_line ?? target.line.old_line;
      if (lineNo === undefined) {
        return;
      }

      setComposerBody("");
      setComposer({
        fileIndex: target.fileIndex,
        hunkIndex: target.hunkIndex,
        filePath: file.display_path,
        side,
        anchorLine: lineNo,
        startLine: lineNo,
        endLine: lineNo,
        patchIndex: file.patch_index,
        messageId: file.message_id,
      });
    },
    [composer, diff, files],
  );

  const handleOpenOrExtendComment = useCallback(
    (
      row: Extract<VirtualDiffRow, { kind: "unified_line" }>,
      extendWithShift: boolean,
    ) => {
      handleOpenOrExtendLineComment(
        {
          fileIndex: row.fileIndex,
          hunkIndex: row.hunkIndex,
          line: row.line,
        },
        extendWithShift,
      );
    },
    [handleOpenOrExtendLineComment],
  );

  const nextExtendableLine = useMemo(() => {
    if (!composer) {
      return null;
    }
    const hunk = files[composer.fileIndex]?.hunks[composer.hunkIndex];
    if (!hunk) {
      return null;
    }
    let best: number | null = null;
    for (const line of hunk.lines) {
      const num = composer.side === "old" ? line.old_line : line.new_line;
      if (num !== undefined && num > composer.endLine) {
        if (best === null || num < best) {
          best = num;
        }
      }
    }
    return best;
  }, [composer, files]);

  const handleSaveComposer = useCallback(() => {
    if (!composer || !diff) {
      return;
    }
    const trimmed = composerBody.trim();
    if (!trimmed) {
      return;
    }
    const anchorLineContent = extractDiffLineContent(
      diff,
      composer.filePath,
      composer.side,
      composer.startLine,
      composer.endLine,
      composer.patchIndex,
      composer.messageId,
    );
    const nextDraft: MarginCommentDraft = {
      id: generateDraftId("manual"),
      itemId,
      revision: diff.revision,
      filePath: composer.filePath,
      side: composer.side,
      startLine: composer.startLine,
      endLine: composer.endLine,
      patchIndex: composer.patchIndex,
      messageId: composer.messageId,
      body: protocol === "github_pr" ? composerBody : trimmed,
      origin: "manual",
      anchorLineContent,
      updatedAt: Math.floor(Date.now() / 1000),
    };
    saveDraft(nextDraft);
    persistPrDraftMutation({ kind: "upsert", draft: nextDraft });
    setComposer(null);
    setComposerBody("");
  }, [composer, composerBody, diff, itemId, persistPrDraftMutation, protocol, saveDraft]);

  const handleUpdateDraftBody = useCallback(
    (draft: MarginCommentDraft, nextBody: string) => {
      const updated: MarginCommentDraft = {
        ...draft,
        body: nextBody,
        anchorLineContent:
          draft.anchorLineContent ??
          extractDiffLineContent(
            diff,
            draft.filePath,
            draft.side,
            draft.startLine,
            draft.endLine,
            draft.patchIndex,
            draft.messageId,
          ),
        updatedAt: Math.floor(Date.now() / 1000),
      };
      saveDraft(updated);
      persistPrDraftMutation({ kind: "upsert", draft: updated, previousDraft: draft });
    },
    [diff, persistPrDraftMutation, saveDraft],
  );

  const handleDeleteDraft = useCallback(
    (draftId: string) => {
      const existing = drafts.find((d) => d.id === draftId);
      deleteDraft(scopeKey, draftId);
      persistPrDraftMutation({ kind: "delete", draftId, previousDraft: existing });
    },
    [deleteDraft, drafts, persistPrDraftMutation, scopeKey],
  );

  const handleAdoptSuggestion = useCallback(
    (sug: AiSuggestionFixture) => {
      const anchorLineContent = extractDiffLineContent(
        diff,
        sug.filePath,
        sug.side,
        sug.startLine,
        sug.endLine,
        sug.patchIndex,
        sug.messageId,
      );
      const draft = adoptSuggestion(sug, anchorLineContent);
      persistPrDraftMutation({ kind: "upsert", draft });
      if (sug.id.startsWith("ensemble:")) {
        return;
      }
      void apiClient
        .updateAgentSuggestionDecision(sug.id, { decision: "adopt" })
        .then(() => {
          void queryClient.invalidateQueries({ queryKey: suggestionsKey });
        })
        .catch((err: unknown) => {
          returnDraftToMargin(scopeKey, draft.id);
          persistPrDraftMutation({ kind: "delete", draftId: draft.id, previousDraft: draft });
          notifyError(err instanceof Error ? err.message : tr("采纳建议失败"));
        });
    },
    [
      adoptSuggestion,
      diff,
      notifyError,
      persistPrDraftMutation,
      queryClient,
      returnDraftToMargin,
      scopeKey,
      suggestionsKey,
    ],
  );

  const handleReturnDraftToMargin = useCallback(
    (draftId: string) => {
      const existing = drafts.find((d) => d.id === draftId);
      returnDraftToMargin(scopeKey, draftId);
      persistPrDraftMutation({ kind: "delete", draftId, previousDraft: existing });
      if (
        existing?.sourceSuggestionId &&
        !existing.sourceSuggestionId.startsWith("ensemble:")
      ) {
        void apiClient
          .updateAgentSuggestionDecision(existing.sourceSuggestionId, {
            decision: "restore",
          })
          .then(() => {
            void queryClient.invalidateQueries({ queryKey: suggestionsKey });
          })
          .catch((err: unknown) => {
            notifyError(err instanceof Error ? err.message : tr("退回建议失败"));
          });
      }
    },
    [
      drafts,
      notifyError,
      persistPrDraftMutation,
      queryClient,
      returnDraftToMargin,
      scopeKey,
      suggestionsKey,
    ],
  );

  const handleDismissSuggestion = useCallback(
    (suggestionId: string) => {
      dismissSuggestion(scopeKey, suggestionId);
      if (suggestionId.startsWith("ensemble:")) {
        return;
      }
      void apiClient
        .updateAgentSuggestionDecision(suggestionId, { decision: "dismiss" })
        .then(() => {
          void queryClient.invalidateQueries({ queryKey: suggestionsKey });
        })
        .catch((err: unknown) => {
          notifyError(err instanceof Error ? err.message : tr("忽略建议失败"));
        });
    },
    [dismissSuggestion, notifyError, queryClient, scopeKey, suggestionsKey],
  );

  const clampedTargetIdx =
    navigationTargets.length === 0
      ? -1
      : Math.min(activePatchIndex, navigationTargets.length - 1);
  const activeTarget =
    clampedTargetIdx >= 0 ? navigationTargets[clampedTargetIdx] ?? null : null;

  const [pickedFile, setPickedFile] = useState<number | null>(null);
  const currentFile = useMemo(() => {
    if (jumpResolution?.status === "matched" || jumpResolution?.status === "missing_line") {
      return jumpResolution.fileIndex;
    }
    // Several files may belong to one mailing-list patch.
    if (pickedFile !== null && files[pickedFile] &&
        matchNavIndexForFile(navigationTargets, files[pickedFile]) === clampedTargetIdx) {
      return pickedFile;
    }
    return activeTarget ? matchFileIndexForTarget(files, activeTarget) : -1;
  }, [activeTarget, clampedTargetIdx, files, jumpResolution, navigationTargets, pickedFile]);
  const currentPath = files[currentFile]?.display_path;
  useEffect(() => {
    if (!treeVisible || !currentPath) return;
    setCollapsedDirs((previous) => {
      const next = new Set(previous);
      for (const dir of previous) {
        if (currentPath.startsWith(dir + "/")) next.delete(dir);
      }
      return next.size === previous.size ? previous : next;
    });
  }, [currentPath, treeVisible, activeJump?.nonce, pendingExplicitNav?.nonce]);
  useEffect(() => {
    if (!treeVisible) return;
    const tree = treeRef.current;
    const row = tree?.querySelector<HTMLElement>('[aria-current="true"]');
    if (!tree || !row) return;
    const bounds = tree.getBoundingClientRect();
    const rect = row.getBoundingClientRect();
    if (rect.top < bounds.top || rect.bottom > bounds.bottom) {
      tree.scrollTop += rect.top - bounds.top - (tree.clientHeight - rect.height) / 2;
    }
  }, [currentFile, treeVisible, collapsedDirs, activeJump?.nonce, diffViewMode]);

  const viewedCount = files.filter((f) => f.viewed).length;
  const viewedPct = files.length > 0 ? Math.round((viewedCount / files.length) * 100) : 0;

  const rowsToRender = useFallbackRender
    ? flattened.rows
        .slice(fallbackWindow.start, fallbackWindow.end)
        .map((row, offset) => ({
          row,
          index: fallbackWindow.start + offset,
          start: 0,
        }))
    : virtualItems
        .map((vi) => ({
          row: flattened.rows[vi.index],
          index: vi.index,
          start: vi.start,
        }))
        .filter((entry): entry is { row: VirtualDiffRow; index: number; start: number } =>
          entry.row !== undefined,
        );

  const renderRow = (row: VirtualDiffRow) => {
    switch (row.kind) {
      case "file_header": {
        const badge = fileStatusBadge(row.file.status);
        return (
          <div className="px-4 py-2 bg-[#FAFAFC] border-y border-black/[0.06] flex items-center justify-between gap-3 text-[12px]">
            <div className="flex items-center gap-2 min-w-0">
              <button
                type="button"
                aria-expanded={!row.collapsed}
                aria-label={`${row.collapsed ? tr("展开") : tr("折叠")} ${row.file.display_path}`}
                className="text-[#86868B] hover:text-[#1D1D1F] cursor-pointer"
                onClick={() => handleToggleFileCollapse(row.fileIndex)}
              >
                {row.collapsed ? (
                  <ChevronRight className="w-3.5 h-3.5" />
                ) : (
                  <ChevronDown className="w-3.5 h-3.5" />
                )}
              </button>
              <span className={`font-mono-code text-[11px] font-semibold ${badge.className}`}>
                {badge.label}
              </span>
              <span className="font-mono-code font-medium text-[#1D1D1F] truncate">
                {row.file.display_path}
              </span>
              {row.file.viewed && (
                <span className="text-[10.5px] text-[#1A7F37] bg-[#34C759]/12 px-1.5 py-0.5 rounded-[4px] shrink-0">
                  {tr("已阅")}
                </span>
              )}
            </div>
            <div className="flex items-center gap-3 shrink-0">
              <span className="font-mono-code text-[11px] text-[#86868B]">
                <span className="text-[#1A7F37]">+{row.file.additions}</span>{" "}
                <span className="text-[#CF222E]">-{row.file.deletions}</span>
              </span>
              <label className="flex items-center gap-1 text-[11.5px] text-[#6E6E73] cursor-pointer">
                <input
                  type="checkbox"
                  checked={row.file.viewed}
                  aria-label={tr("{0} 已阅", row.file.display_path)}
                  className="w-3.5 h-3.5 accent-[#0071E3] cursor-pointer"
                  onChange={(e) =>
                    onToggleViewed(revision, row.file.display_path, e.target.checked)
                  }
                />
                {tr("已阅")}
              </label>
            </div>
          </div>
        );
      }

      case "binary_notice":
        return (
          <div className="px-4 py-2 bg-white text-[12px] text-[#6E6E73] italic">
            {tr("二进制文件，无法显示文本 Diff。")}
          </div>
        );

      case "hunk_header":
        return (
          <div className="px-4 py-1 bg-[#F5F5F7] text-[11.5px] font-mono-code text-[#6E6E73] border-b border-black/[0.04]">
            {row.header}
          </div>
        );

      case "expand_control":
        return (
          <button
            type="button"
            disabled={row.loading}
            className="w-full px-4 py-1 bg-[#F7F9FC] hover:bg-[#EDF3FB] border-b border-black/[0.04] flex items-center justify-center gap-1.5 text-[11.5px] text-[#0071E3] cursor-pointer disabled:opacity-60"
            onClick={() => void handleExpandContext(row)}
          >
            {row.direction === "up" ? (
              <ChevronsUp className="w-3.5 h-3.5" />
            ) : (
              <ChevronsDown className="w-3.5 h-3.5" />
            )}
            {row.loading
              ? tr("正在加载上下文…")
              : row.direction === "up"
                ? tr("向上展开 {0} 行", row.maxLines)
                : tr("向下展开 {0} 行", row.maxLines)}
          </button>
        );

      case "context_notice":
        return (
          <div
            role="status"
            className="px-4 py-1.5 bg-[#FFF8EB] border-b border-[#FF9500]/20 text-[11.5px] text-[#8A4B00]"
          >
            {row.message}
          </div>
        );

      case "context_line": {
        const ctxKey = hunkContextKey(row.fileIndex, row.hunkIndex);
        const tokens = expandedTokensByKey.get(
          `ctx-${row.contextGroup}:${ctxKey}`,
        )?.[row.contextLineIndex];
        return (
          <div className="grid grid-cols-[48px_18px_1fr] pr-4 font-mono-code text-code leading-[1.62] bg-[#FAFBFD] text-[#4E5969]">
            <span className="text-right pr-2.5 select-none text-line-number text-[#71717A]">
              {row.line.line_number}
            </span>
            <span className="text-center select-none"> </span>
            <HighlightedCode tokens={tokens} content={row.line.content} />
          </div>
        );
      }

      case "unified_line": {
        const isFlashing = flashingLineSet.has(row.lineKey);
        const isDel = row.line.kind === "deletion";
        const isAdd = row.line.kind === "addition";
        const side: "old" | "new" = isDel ? "old" : "new";
        const displayLineNo = isDel
          ? row.line.old_line
          : row.line.new_line ?? row.line.old_line;
        const sign = isAdd ? "+" : isDel ? "-" : " ";
        const rowBg = isAdd
          ? "bg-[#F1FBF4] text-[#164E27]"
          : isDel
            ? "bg-[#FFF3F2] text-[#7C1D24]"
            : "bg-white text-[#24292F]";
        const lnColor = isDel ? "text-[#CF222E]/80" : "text-[#71717A]";
        const anchoredCard = marginCardByLineKey.get(row.lineKey);
        const isAnchoredActive = Boolean(
          anchoredCard && activeMarginCardId === anchoredCard.id,
        );
        const inComposerRange = Boolean(
          composer &&
            displayLineNo !== undefined &&
            composer.fileIndex === row.fileIndex &&
            composer.hunkIndex === row.hunkIndex &&
            composer.side === side &&
            displayLineNo >= composer.startLine &&
            displayLineNo <= composer.endLine,
        );
        return (
          <div
            ref={(node) => {
              if (node) {
                lineRefs.current.set(row.lineKey, node);
              } else {
                lineRefs.current.delete(row.lineKey);
              }
            }}
            data-diff-line={row.lineKey}
            data-line-number={displayLineNo}
            data-line-kind={row.line.kind}
            data-flashing={isFlashing ? "true" : undefined}
            data-in-comment-range={inComposerRange ? "true" : undefined}
            data-anchored-card={anchoredCard?.id}
            onMouseEnter={() => {
              if (anchoredCard) {
                setActiveMarginCardId(anchoredCard.id);
              }
            }}
            onClick={(e) => {
              if (e.shiftKey) {
                e.preventDefault();
                handleOpenOrExtendComment(row, true);
              } else if (anchoredCard) {
                setRailOverride(true);
                setActiveMarginCardId(anchoredCard.id);
              }
            }}
            className={`group grid grid-cols-[20px_calc(5ch+6px)_18px_minmax(0,1fr)] pr-4 font-mono-code text-code leading-[1.62] ${rowBg} ${
              isFlashing ? "diff-line-flash" : ""
            } ${
              anchoredCard
                ? `diff-line-anchored ${
                    anchoredCard.highestSeverity === "high"
                      ? "sev-high"
                      : "sev-note"
                  } ${isAnchoredActive ? "is-active" : ""}`
                : ""
            } ${inComposerRange ? "diff-line-in-range" : ""}`}
          >
            <div className="flex items-center justify-center">
              {displayLineNo !== undefined && (
                <button
                  type="button"
                  aria-label={tr("在 {0}:{1} ({2}) 添加评论", row.filePath, displayLineNo, side)}
                  title={tr("点击添加评论（Shift+Click 可选择多行范围）")}
                  className="w-4 h-4 rounded-[4px] bg-[#0071E3] text-white flex items-center justify-center opacity-0 group-hover:opacity-100 focus:opacity-100 transition-opacity cursor-pointer"
                  onClick={(e) => {
                    e.stopPropagation();
                    handleOpenOrExtendComment(row, e.shiftKey);
                  }}
                >
                  <Plus className="w-2.5 h-2.5" />
                </button>
              )}
            </div>
            <span className={`text-right pr-2 select-none text-line-number ${lnColor}`}>
              {displayLineNo ?? ""}
            </span>
            <span className="text-center select-none font-semibold">{sign}</span>
            <HighlightedCode
              tokens={
                hunkTokensByKey.get(`hunk:${row.fileIndex}:${row.hunkIndex}`)?.[
                  row.lineIndex
                ]
              }
              content={row.line.content}
              wrap={wrapLines}
            />
          </div>
        );
      }

      case "inline_draft":
        return (
          <InlineDraftCard
            protocol={protocol}
            draft={row.draft}
            editingBody={editingDrafts[row.draft.id]}
            onStartEdit={(d) => startEditingDraft(scopeKey, d.id, d.body)}
            onEditBodyChange={(id, nextBody) =>
              updateEditingDraft(scopeKey, id, nextBody)
            }
            onCancelEdit={(id) => cancelEditingDraft(scopeKey, id)}
            onUpdateBody={handleUpdateDraftBody}
            onDelete={handleDeleteDraft}
            onReturnToMargin={handleReturnDraftToMargin}
          />
        );

      case "inline_composer":
        return composer ? (
          <InlineCommentComposer
            protocol={protocol}
            filePath={composer.filePath}
            side={composer.side}
            startLine={composer.startLine}
            endLine={composer.endLine}
            canExtend={nextExtendableLine !== null}
            initialBody={composerBody}
            onBodyChange={setComposerBody}
            onExtendOneLine={() => {
              if (nextExtendableLine !== null) {
                setComposer((prev) =>
                  prev ? { ...prev, endLine: nextExtendableLine } : null,
                );
              }
            }}
            onSave={handleSaveComposer}
            onCancel={() => {
              setComposer(null);
              setComposerBody("");
            }}
          />
        ) : null;

      case "split_line": {
        const hunkTokens = hunkTokensByKey.get(
          `hunk:${row.fileIndex}:${row.hunkIndex}`,
        );
        const leftFlash = row.leftLineKey
          ? flashingLineSet.has(row.leftLineKey)
          : false;
        const rightFlash = row.rightLineKey
          ? flashingLineSet.has(row.rightLineKey)
          : false;
        const left = row.pair.left;
        const right = row.pair.right;
        const leftLineNo = left?.line.old_line;
        const rightLineNo = right?.line.new_line;
        const leftCard = row.leftLineKey
          ? marginCardByLineKey.get(row.leftLineKey)
          : undefined;
        const rightCard = row.rightLineKey
          ? marginCardByLineKey.get(row.rightLineKey)
          : undefined;
        const leftActive = Boolean(
          leftCard && activeMarginCardId === leftCard.id,
        );
        const rightActive = Boolean(
          rightCard && activeMarginCardId === rightCard.id,
        );
        const leftInRange = Boolean(
          composer &&
            leftLineNo !== undefined &&
            composer.fileIndex === row.fileIndex &&
            composer.hunkIndex === row.hunkIndex &&
            composer.side === "old" &&
            leftLineNo >= composer.startLine &&
            leftLineNo <= composer.endLine,
        );
        const rightInRange = Boolean(
          composer &&
            rightLineNo !== undefined &&
            composer.fileIndex === row.fileIndex &&
            composer.hunkIndex === row.hunkIndex &&
            composer.side === "new" &&
            rightLineNo >= composer.startLine &&
            rightLineNo <= composer.endLine,
        );
        const leftBg = !left
          ? "bg-[#F7F7F9]"
          : left.line.kind === "deletion"
            ? "bg-[#FFF3F2] text-[#7C1D24]"
            : "bg-white text-[#24292F]";
        const rightBg = !right
          ? "bg-[#F7F7F9]"
          : right.line.kind === "addition"
            ? "bg-[#F1FBF4] text-[#164E27]"
            : "bg-white text-[#24292F]";

        return (
          <div
            className={`grid grid-cols-2 font-mono-code text-code leading-[1.6] border-b border-black/[0.025] ${
              wrapLines ? "w-full" : "min-w-[1120px]"
            }`}
          >
            <div
              ref={(node) => {
                if (row.leftLineKey) {
                  if (node) {
                    lineRefs.current.set(row.leftLineKey, node);
                  } else {
                    lineRefs.current.delete(row.leftLineKey);
                  }
                }
              }}
              data-diff-line={row.leftLineKey}
              data-split-side="left"
              data-line-number={leftLineNo}
              data-flashing={leftFlash ? "true" : undefined}
              data-in-comment-range={leftInRange ? "true" : undefined}
              data-anchored-card={leftCard?.id}
              onMouseEnter={() => {
                if (leftCard) {
                  setActiveMarginCardId(leftCard.id);
                }
              }}
              onClick={(e) => {
                if (e.shiftKey && left && leftLineNo !== undefined) {
                  e.preventDefault();
                  handleOpenOrExtendLineComment(
                    {
                      fileIndex: row.fileIndex,
                      hunkIndex: row.hunkIndex,
                      line: left.line,
                      side: "old",
                    },
                    true,
                  );
                } else if (leftCard) {
                  setRailOverride(true);
                  setActiveMarginCardId(leftCard.id);
                }
              }}
              className={`group grid grid-cols-[calc(22px+5ch)_12px_minmax(0,1fr)] pr-2 border-r border-black/[0.06] min-w-0 overflow-x-auto ${leftBg} ${
                leftFlash ? "diff-line-flash" : ""
              } ${
                leftCard
                  ? `diff-line-anchored ${
                      leftCard.highestSeverity === "high"
                        ? "sev-high"
                        : "sev-note"
                    } ${leftActive ? "is-active" : ""}`
                  : ""
              } ${leftInRange ? "diff-line-in-range" : ""}`}
            >
              <div className="grid grid-cols-[18px_1fr] items-start pr-1 select-none">
                {left && leftLineNo !== undefined && (
                  <button
                    type="button"
                    aria-label={tr("在 {0}:{1} (old) 添加评论", row.filePath, leftLineNo)}
                    title={tr("点击添加评论（Shift+Click 可选择多行范围）")}
                    className="mt-[2px] justify-self-center w-4 h-4 rounded-[4px] bg-[#0071E3] text-white flex items-center justify-center opacity-0 group-hover:opacity-100 focus:opacity-100 transition-opacity cursor-pointer"
                    onClick={(e) => {
                      e.stopPropagation();
                      handleOpenOrExtendLineComment(
                        {
                          fileIndex: row.fileIndex,
                          hunkIndex: row.hunkIndex,
                          line: left.line,
                          side: "old",
                        },
                        e.shiftKey,
                      );
                    }}
                  >
                    <Plus className="w-2.5 h-2.5" />
                  </button>
                )}
                <span className={`col-start-2 text-right tabular-nums text-line-number ${left?.line.kind === "deletion" ? "text-[#CF222E]/80" : "text-[#71717A]"}`}>
                  {leftLineNo ?? ""}
                </span>
              </div>
              <span className="text-center select-none font-semibold">
                {left?.line.kind === "deletion" ? "-" : " "}
              </span>
              {left ? (
                <HighlightedCode
                  tokens={hunkTokens?.[left.lineIndex]}
                  content={left.line.content}
                  wrap={wrapLines}
                />
              ) : (
                <span />
              )}
            </div>
            <div
              ref={(node) => {
                if (row.rightLineKey) {
                  if (node) {
                    lineRefs.current.set(row.rightLineKey, node);
                  } else {
                    lineRefs.current.delete(row.rightLineKey);
                  }
                }
              }}
              data-diff-line={row.rightLineKey}
              data-split-side="right"
              data-line-number={rightLineNo}
              data-flashing={rightFlash ? "true" : undefined}
              data-in-comment-range={rightInRange ? "true" : undefined}
              data-anchored-card={rightCard?.id}
              onMouseEnter={() => {
                if (rightCard) {
                  setActiveMarginCardId(rightCard.id);
                }
              }}
              onClick={(e) => {
                if (e.shiftKey && right && rightLineNo !== undefined) {
                  e.preventDefault();
                  handleOpenOrExtendLineComment(
                    {
                      fileIndex: row.fileIndex,
                      hunkIndex: row.hunkIndex,
                      line: right.line,
                      side: "new",
                    },
                    true,
                  );
                } else if (rightCard) {
                  setRailOverride(true);
                  setActiveMarginCardId(rightCard.id);
                }
              }}
              className={`group grid grid-cols-[calc(22px+5ch)_12px_minmax(0,1fr)] pr-2 min-w-0 overflow-x-auto ${rightBg} ${
                rightFlash ? "diff-line-flash" : ""
              } ${
                rightCard
                  ? `diff-line-anchored ${
                      rightCard.highestSeverity === "high"
                        ? "sev-high"
                        : "sev-note"
                    } ${rightActive ? "is-active" : ""}`
                  : ""
              } ${rightInRange ? "diff-line-in-range" : ""}`}
            >
              <div className="grid grid-cols-[18px_1fr] items-start pr-1 select-none">
                {right && rightLineNo !== undefined && (
                  <button
                    type="button"
                    aria-label={tr("在 {0}:{1} (new) 添加评论", row.filePath, rightLineNo)}
                    title={tr("点击添加评论（Shift+Click 可选择多行范围）")}
                    className="mt-[2px] justify-self-center w-4 h-4 rounded-[4px] bg-[#0071E3] text-white flex items-center justify-center opacity-0 group-hover:opacity-100 focus:opacity-100 transition-opacity cursor-pointer"
                    onClick={(e) => {
                      e.stopPropagation();
                      handleOpenOrExtendLineComment(
                        {
                          fileIndex: row.fileIndex,
                          hunkIndex: row.hunkIndex,
                          line: right.line,
                          side: "new",
                        },
                        e.shiftKey,
                      );
                    }}
                  >
                    <Plus className="w-2.5 h-2.5" />
                  </button>
                )}
                <span className="col-start-2 text-right tabular-nums text-line-number text-[#71717A]">
                  {rightLineNo ?? ""}
                </span>
              </div>
              <span className="text-center select-none font-semibold">
                {right?.line.kind === "addition" ? "+" : " "}
              </span>
              {right ? (
                <HighlightedCode
                  tokens={hunkTokens?.[right.lineIndex]}
                  content={right.line.content}
                  wrap={wrapLines}
                />
              ) : (
                <span />
              )}
            </div>
          </div>
        );
      }
    }
  };

  return (
    <section ref={paneRef} className="flex flex-col flex-auto min-h-fit rounded-[10px] bg-[#F7F7F9] border border-black/[0.06] overflow-hidden">
      <div className="shrink-0 px-3 py-2 hairline-b bg-white/85 flex flex-wrap items-center gap-2">
        <div className="contents whitespace-nowrap">
          {diffViewMode !== "range-diff" && (
            <button
              type="button"
              ref={treeButtonRef}
              aria-label={tr("收起或展开文件树")}
              className="p-1 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
              aria-expanded={treeVisible}
              title={treeVisible ? tr("收起文件树") : tr("展开文件树")}
              onClick={() => {
                if (compactTree) {
                  setTreeOverlay(!treeOverlay);
                  if (compactRail) setRailOverride(false);
                } else toggleFileTree();
              }}
            >
              <PanelLeft className="w-3.5 h-3.5" />
            </button>
          )}
          <div role="group" aria-label={tr("Diff 视图模式")} className="seg-track">
            {VIEW_MODES.map((m) => (
              <button
                key={m.id}
                type="button"
                aria-pressed={diffViewMode === m.id}
                className={`seg-btn text-[12px] py-0.5 px-2.5 ${diffViewMode === m.id ? "active" : ""}`}
                onClick={() => setDiffViewMode(m.id)}
              >
                {m.label}
              </button>
            ))}
          </div>
          {files.length > 0 && (
            <div className="flex items-center gap-2 text-[11.5px] text-[#6E6E73]">
              <span aria-label={tr("已阅进度")}>
                {tr("已阅")} {viewedCount} / {files.length}
              </span>
              <div className="hidden xl:block w-16 h-1.5 rounded-full bg-black/[0.07] overflow-hidden">
                <div
                  className="h-full bg-[#34C759] transition-all"
                  style={{ width: `${viewedPct}%` }}
                />
              </div>
            </div>
          )}
          {diffViewMode !== "range-diff" && (
            <button
              type="button"
              aria-label={tr("自动换行")}
              aria-pressed={wrapLines}
              title={wrapLines ? tr("关闭自动换行（启用横向滚动）") : tr("开启自动换行")}
              onClick={() => setWrapLines((prev) => !prev)}
              className={`inline-flex items-center gap-1 px-2 py-1 rounded-[6px] text-[12px] font-medium border transition-colors cursor-pointer ${
                wrapLines
                  ? "bg-[#0071E3]/10 border-[#0071E3]/30 text-[#0058B3]"
                  : "bg-white border-black/[0.08] text-[#6E6E73] hover:text-[#1D1D1F]"
              }`}
            >
              <WrapText className="w-3.5 h-3.5" />
              <span>{tr("换行")}</span>
            </button>
          )}
          {diffViewMode !== "range-diff" && marginCards.length > 0 && (
            <button
              type="button"
              ref={railButtonRef}
              aria-expanded={railVisible}
              title={railVisible ? tr("收起行间批注") : tr("定位并展开行间批注")}
              onClick={() => {
                setTreeOverlay(false);
                setRailOverride(!railVisible);
                if (railVisible) return;
                const target = marginCards.find((card) => card.id in cardTops) ?? marginCards[0];
                if (!target) return;
                setActiveMarginCardId(target.id);
                if (marginRailRef.current) marginRailRef.current.scrollTop = 0;
                jumpToCodeAnchor(target.anchor);
              }}
              className="rounded-[6px] border border-black/10 px-2 py-1 text-[12px] text-[#424245] aria-expanded:bg-[#0071E3]/10 aria-expanded:text-[#0058B3] cursor-pointer"
            >
              {tr("批注")} {marginCards.length}
            </button>
          )}
          <button
            type="button"
            aria-pressed={ensembleOpen}
            onClick={() => setEnsembleOpen((prev) => !prev)}
            className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-[6px] text-[12px] font-medium border transition-colors cursor-pointer ${
              ensembleOpen
                ? "bg-[#0071E3]/10 border-[#0071E3]/30 text-[#0058B3]"
                : "bg-white border-black/[0.08] text-[#6E6E73] hover:text-[#1D1D1F]"
            }`}
          >
            <Layers className="w-3.5 h-3.5" />
            <span>{tr("聚合评审")}</span>
            {latestEnsembleClusterCount > 0 && (
              <span className="font-mono-code text-[10.5px] px-1 rounded-[4px] bg-[#0071E3]/12 text-[#0058B3]">
                {latestEnsembleClusterCount}
              </span>
            )}
          </button>
        </div>

        {activeTarget && (
          <div
            aria-label={tr("当前导航目标")}
            title={activeTarget.label}
            className="ml-auto flex items-center gap-2 text-[12px] text-[#6E6E73] bg-white px-2.5 py-0.5 rounded-[6px] border border-black/[0.06] max-w-[45%]"
          >
            <span className={protocol === "github_pr" ? "sr-only" : "truncate font-medium text-[#1D1D1F]"}>
              {activeTarget.label}
            </span>
            {activeTarget.subtitle && (
              <span className="hidden xl:inline font-mono-code text-[11px] text-[#606067] shrink-0">
                {activeTarget.subtitle}
              </span>
            )}
            <span className="font-mono-code text-[11px] text-[#606067] shrink-0 tabular-nums">
              {clampedTargetIdx + 1} / {navigationTargets.length}
            </span>
          </div>
        )}
      </div>

      {diffViewMode !== "range-diff" && activeJump && jumpResolution?.status === "matched" && (
        <div
          key={activeJump.nonce}
          aria-label={tr("代码定位高亮")}
          className="px-4 py-2 hairline-b bg-[#0071E3]/[0.06] flex items-center justify-between gap-2 text-[12px]"
        >
          <span className="font-mono-code text-[#0058B3] [overflow-wrap:anywhere]">
            {tr("已定位：")}{formatJumpLocation(activeJump.anchor)}
          </span>
          <button
            type="button"
            aria-label={tr("清除定位高亮")}
            className="text-[#6E6E73] hover:text-[#1D1D1F] cursor-pointer"
            onClick={onClearJump}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}

      {isLoading && (
        <div className="px-5 py-10 text-center text-[12.5px] text-[#86868B]">
          {tr("正在加载 Diff…")}
        </div>
      )}

      {!isLoading && errorMessage && (
        <div
          role="alert"
          className="m-5 px-4 py-3 rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
        >
          {errorMessage}
        </div>
      )}

      {!isLoading && !errorMessage && diffViewMode === "range-diff" && (
        <RangeDiffView
          itemId={itemId}
          availableRevisions={diff?.available_revisions ?? []}
        />
      )}

      {!isLoading && !errorMessage && diffViewMode !== "range-diff" && (
        <div className="relative flex flex-1 basis-0 min-h-[260px]">
          {overlayVisible && (
            <button
              type="button"
              aria-label={tr("返回代码")}
              className="absolute inset-0 z-10 bg-black/10"
              onClick={closeOverlay}
            />
          )}
          {treeVisible && files.length > 0 && (
            <aside
              ref={treeRef}
              tabIndex={-1}
              aria-label={tr("改动文件树")}
              style={{ width: treeWidth }}
              className={`max-w-[85%] shrink-0 border-r border-black/[0.06] bg-[#FAFAFC] p-1.5 overflow-y-auto ${compactTree ? "absolute inset-y-0 left-0 z-20 shadow-lg" : ""}`}
            >
              <FileTreeBranch
                nodes={treeNodes}
                currentFile={currentFile}
                depth={0}
                collapsedDirs={collapsedDirs}
                onToggleDir={handleToggleDir}
                onSelectFile={(index) => {
                  if (treeOverlay) closeOverlay();
                  handleSelectFile(index);
                }}
                onToggleViewed={(path, viewed) =>
                  onToggleViewed(revision, path, viewed)
                }
              />
            </aside>
          )}

          {treeVisible && !compactTree && files.length > 0 && (
            <div
              role="separator"
              aria-label={tr("文件树宽度")}
              aria-orientation="vertical"
              aria-valuemin={224}
              aria-valuemax={maxTreeWidth}
              aria-valuenow={Math.round(treeWidth)}
              tabIndex={0}
              title={tr("拖动调整文件树宽度，双击恢复默认")}
              className="relative z-10 -mx-1 w-2 shrink-0 touch-none cursor-col-resize hover:bg-[#0071E3]/30 focus-visible:bg-[#0071E3]/40"
              onPointerDown={(event) => event.currentTarget.setPointerCapture(event.pointerId)}
              onPointerMove={(event) => {
                if (!event.currentTarget.hasPointerCapture(event.pointerId)) return;
                const left = treeRef.current?.getBoundingClientRect().left;
                if (left !== undefined) {
                  setCustomTreeWidth(Math.max(224, Math.min(maxTreeWidth, event.clientX - left)));
                }
              }}
              onDoubleClick={() => setCustomTreeWidth(null)}
              onKeyDown={(event) => {
                if (event.key === "Home") setCustomTreeWidth(null);
                else if (event.key === "ArrowLeft") setCustomTreeWidth(Math.max(224, treeWidth - 16));
                else if (event.key === "ArrowRight") setCustomTreeWidth(Math.min(maxTreeWidth, treeWidth + 16));
                else return;
                event.preventDefault();
              }}
            />
          )}

          <div
            ref={diffStageRef}
            className="relative flex-1 min-w-0 flex overflow-hidden bg-white"
          >
            <div
              ref={scrollParentRef}
              onScroll={trackVisibleJump}
              inert={overlayVisible}
              aria-label={tr("Diff 代码区")}
              className="flex-1 min-w-0 overflow-auto bg-white"
            >
              {flattened.rows.length === 0 ? (
                <div className="px-5 py-10 text-center text-[12.5px] text-[#6E6E73]">
                  {tr("当前版本暂无可显示的 Diff 内容。")}
                </div>
              ) : useFallbackRender ? (
                <div className="pb-[76px]">
                  {rowsToRender.map(({ row }) => (
                    <div key={row.key}>{renderRow(row)}</div>
                  ))}
                </div>
              ) : (
                <div
                  style={{
                    height: `${virtualizer.getTotalSize()}px`,
                    position: "relative",
                    width: "100%",
                  }}
                >
                  {rowsToRender.map(({ row, index, start }) => (
                    <div
                      key={row.key}
                      data-index={index}
                      ref={virtualizer.measureElement}
                      style={{
                        position: "absolute",
                        top: 0,
                        left: 0,
                        width: "100%",
                        transform: `translateY(${start}px)`,
                      }}
                    >
                      {renderRow(row)}
                    </div>
                  ))}
                </div>
              )}
            </div>

            {marginCards.length > 0 && (
              <>
                <svg
                  aria-label={tr("批注连线")}
                  style={{ display: railVisible && !compactRail ? undefined : "none" }}
                  className="pointer-events-none absolute inset-0 w-full h-full overflow-visible z-10"
                >
                  {connectorPaths.map((p) => {
                    const isActive = activeMarginCardId === p.id;
                    const stroke =
                      p.severity === "high"
                        ? isActive
                          ? "#FF9500"
                          : "rgba(255, 149, 0, 0.45)"
                        : isActive
                          ? "#0071E3"
                          : "rgba(0, 113, 227, 0.36)";
                    const strokeWidth = isActive ? 2 : 1.25;
                    return (
                      <g key={p.id}>
                        <path
                          data-connector-id={p.id}
                          d={p.d}
                          fill="none"
                          stroke={stroke}
                          strokeWidth={strokeWidth}
                          strokeLinecap="round"
                        />
                        <circle
                          cx={p.x1}
                          cy={p.y1}
                          r={isActive ? 3.5 : 2.5}
                          fill={stroke}
                        />
                        <circle
                          cx={p.x2}
                          cy={p.y2}
                          r={isActive ? 3 : 2}
                          fill={stroke}
                        />
                      </g>
                    );
                  })}
                </svg>

                <aside
                  ref={marginRailRef}
                  tabIndex={-1}
                  aria-label={tr("行间讨论与 AI 建议")}
                  aria-hidden={!railVisible}
                  style={{ width: railWidth }}
                  className={`max-w-[85%] shrink-0 border-l border-black/[0.06] bg-[#F7F7F9] overflow-y-auto ${compactRail || !railVisible ? "absolute inset-y-0 right-0 z-20" : "relative"} ${railVisible ? "" : "invisible"}`}
                >
                  <div
                    className="relative w-full"
                    style={{ minHeight: `${railMinHeight}px` }}
                  >
                    {railVisible && !hasVisibleCards && (
                      <p className="p-4 text-[12px] text-[#606067]">{tr("当前代码区域暂无批注。滚动到带标记的行查看讨论。")}</p>
                    )}
                    {marginCards
                      .filter((card) => card.id in cardTops)
                      .map((card) => (
                        <MarginCard
                          key={card.id}
                          card={card}
                          protocol={protocol}
                          itemId={itemId}
                          latestRevision={latestRevision}
                          top={cardTops[card.id]!}
                          targetSuggestionId={activeJump?.anchor.suggestionId}
                          isActive={activeMarginCardId === card.id}
                          onActivate={setActiveMarginCardId}
                          onDeactivate={() => setActiveMarginCardId(null)}
                          onMeasure={handleMeasureMarginCard}
                          onAdoptSuggestion={handleAdoptSuggestion}
                          onDismissSuggestion={handleDismissSuggestion}
                          onReplyToFloor={onReplyToFloor}
                        />
                      ))}
                  </div>
                </aside>
              </>
            )}
          </div>
        </div>
      )}

      {ensembleOpen && (
        <EnsemblePanel
          itemId={itemId}
          revision={revisionForEnsemble}
          runs={ensembleRuns}
          isLoading={ensembleRunsQuery.isLoading}
          isRunning={startEnsembleMutation.isPending}
          errorMessage={
            ensembleActionError ??
            (ensembleRunsQuery.error instanceof Error
              ? ensembleRunsQuery.error.message
              : null)
          }
          onStartRun={(providers) => startEnsembleMutation.mutate(providers)}
          onCancelRun={(runId) => cancelEnsembleMutation.mutate(runId)}
          onClusterDecision={async (event) => {
            await decisionEnsembleMutation.mutateAsync(event);
          }}
          onJumpToAnchor={(anchor) => jumpToCodeAnchor(anchor)}
        />
      )}
    </section>
  );
}
