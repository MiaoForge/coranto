import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useQuery } from "@tanstack/react-query";
import {
  ChevronDown,
  ChevronRight,
  ChevronsDown,
  ChevronsUp,
  Folder,
  FolderOpen,
  GitCompare,
  PanelLeft,
  X,
} from "lucide-react";
import type {
  DiffFileDto,
  ItemDiffResponse,
  NavigationTargetDto,
  RangeDiffEntryStatus,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import {
  type CodeAnchor,
  type DiffViewMode,
  type PendingCodeJump,
  useUiStore,
} from "../store/uiStore";
import {
  buildFileDirectoryTree,
  flattenDiffRows,
  formatUnavailableReason,
  hunkContextKey,
  type DiffTreeNode,
  type HunkExpandedContext,
  type VirtualDiffRow,
} from "../utils/diffLayout";
import { normalizeRepoPath, resolveDiffAnchor } from "../utils/discussion";
import { useHighlightedLines } from "../utils/shiki";

const FALLBACK_WINDOW_SIZE = 120;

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
  diff: ItemDiffResponse | null;
  navigationTargets: ReadonlyArray<NavigationTargetDto>;
  isLoading: boolean;
  errorMessage: string | null;
  activeJump: PendingCodeJump | null;
  onClearJump: () => void;
  onToggleViewed: (revision: string, filePath: string, viewed: boolean) => void;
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
      return { symbol: "=", label: "未变", className: "text-[#6E6E73] bg-black/[0.04]" };
    case "modified":
      return { symbol: "!", label: "有改动", className: "text-[#9A6700] bg-[#FF9500]/12" };
    case "removed":
      return { symbol: "<", label: "已移除", className: "text-[#CF222E] bg-[#CF222E]/10" };
    case "added":
      return { symbol: ">", label: "新增", className: "text-[#1A7F37] bg-[#34C759]/12" };
  }
}

function HighlightedCode({
  filePath,
  content,
}: {
  filePath: string;
  content: string;
}) {
  const single = useMemo(() => [content], [content]);
  const tokens = useHighlightedLines(filePath, single);
  const lineTokens = tokens[0] ?? [{ content }];

  return (
    <span className="whitespace-pre">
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
  depth,
  collapsedDirs,
  onToggleDir,
  onSelectFile,
  onToggleViewed,
}: {
  nodes: ReadonlyArray<DiffTreeNode>;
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
                style={{ paddingLeft: `${8 + depth * 12}px` }}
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
        return (
          <li
            key={`file:${node.path}:${node.fileIndex}`}
            style={{ paddingLeft: `${8 + depth * 12}px` }}
            className="py-1 pr-2 rounded-[6px] flex items-center gap-1.5 text-[12px] hover:bg-black/[0.04]"
          >
            <input
              type="checkbox"
              checked={node.file.viewed}
              aria-label={`标记 ${node.file.display_path} 已阅`}
              className="w-3.5 h-3.5 shrink-0 accent-[#0071E3] cursor-pointer"
              onChange={(e) => onToggleViewed(node.file.display_path, e.target.checked)}
            />
            <button
              type="button"
              className="flex-1 min-w-0 flex items-center justify-between gap-1.5 text-left cursor-pointer"
              onClick={() => onSelectFile(node.fileIndex)}
            >
              <span className="flex items-center gap-1.5 min-w-0">
                <span className={`font-mono-code text-[10.5px] font-semibold shrink-0 ${badge.className}`}>
                  {badge.label}
                </span>
                <span
                  className={`truncate font-mono-code text-[11.5px] ${
                    node.file.viewed ? "text-[#86868B] line-through" : "text-[#1D1D1F]"
                  }`}
                >
                  {node.name}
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
        <label className="text-[#6E6E73]">
          旧版本
          <select
            aria-label="range-diff 旧版本"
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
          新版本
          <select
            aria-label="range-diff 新版本"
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
      </div>

      <details className="text-[11.5px] text-[#6E6E73]">
        <summary className="cursor-pointer hover:text-[#1D1D1F] select-none">
          显式基线 / Commit 覆盖（Mailing List 可选）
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

      {!queryEnabled && (
        <div className="px-4 py-6 rounded-[8px] bg-white border border-black/[0.06] text-center text-[12.5px] text-[#6E6E73]">
          需要至少一个可用版本才能计算 `git range-diff`。
        </div>
      )}

      {rangeQuery.isLoading && (
        <div className="px-4 py-6 text-center text-[12.5px] text-[#86868B]">
          正在计算 git range-diff…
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
          aria-label="range-diff 不可用"
          className="px-4 py-4 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 text-[12.5px] text-[#8A4B00]"
        >
          <div className="font-medium">
            {formatUnavailableReason(rangeQuery.data.unavailable_reason)}
          </div>
          {rangeQuery.data.unavailable_message && (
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
              两个版本范围之间没有差异条目。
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
                    <pre className="px-4 py-3 border-t border-black/[0.06] bg-[#FAFAFC] font-mono-code text-[11.5px] text-[#24292F] overflow-x-auto whitespace-pre">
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
  diff,
  navigationTargets,
  isLoading,
  errorMessage,
  activeJump,
  onClearJump,
  onToggleViewed,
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
  const lineRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const treeScrollNonceRef = useRef(1);
  const revision = diff?.revision ?? "";
  const scopeKey = `${itemId}:${revision}`;

  const mountedRef = useRef(true);
  const scopeKeyRef = useRef(scopeKey);
  const contextReqGenRef = useRef<Map<string, number>>(new Map());
  const lastExpandedJumpNonceRef = useRef<number | null>(null);
  const lastScrolledJumpNonceRef = useRef<number | null>(null);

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
    setPendingTreeScroll(null);
    setManualCollapse({});
    setExpandedByHunk({});
    setLoadingContextKeys(new Set());
  }, [scopeKey]);

  const files = useMemo(() => diff?.files ?? [], [diff?.files]);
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
  const flattened = useMemo(
    () =>
      flattenDiffRows(
        files,
        flatMode,
        collapsedFileIndices,
        expandedByHunk,
        loadingContextKeys,
      ),
    [files, flatMode, collapsedFileIndices, expandedByHunk, loadingContextKeys],
  );

  const virtualizer = useVirtualizer({
    count: flattened.rows.length,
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
    virtualizer.scrollToIndex(rowIdx, { align: "center" });
    const el = lineRefs.current.get(jumpResolution.primaryLineKey);
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "center" });
    }
  }, [activeJump, diffViewMode, flattened.lineKeyToRowIndex, jumpResolution, virtualizer]);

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
        const msg = err instanceof Error ? err.message : "上下文展开请求失败";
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

  const clampedTargetIdx =
    navigationTargets.length === 0
      ? -1
      : Math.min(activePatchIndex, navigationTargets.length - 1);
  const activeTarget =
    clampedTargetIdx >= 0 ? navigationTargets[clampedTargetIdx] ?? null : null;

  const viewedCount = files.filter((f) => f.viewed).length;
  const viewedPct = files.length > 0 ? Math.round((viewedCount / files.length) * 100) : 0;

  const virtualItems = virtualizer.getVirtualItems();
  const useFallbackRender = virtualItems.length === 0 && flattened.rows.length > 0;
  const rowsToRender = useFallbackRender
    ? (() => {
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
        return flattened.rows
          .slice(start, end)
          .map((row, offset) => ({ row, index: start + offset, start: 0 }));
      })()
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
                aria-label={`${row.collapsed ? "展开" : "折叠"} ${row.file.display_path}`}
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
                  已阅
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
                  aria-label={`${row.file.display_path} 已阅`}
                  className="w-3.5 h-3.5 accent-[#0071E3] cursor-pointer"
                  onChange={(e) =>
                    onToggleViewed(revision, row.file.display_path, e.target.checked)
                  }
                />
                已阅
              </label>
            </div>
          </div>
        );
      }

      case "binary_notice":
        return (
          <div className="px-4 py-2 bg-white text-[12px] text-[#6E6E73] italic">
            二进制文件，无法显示文本 Diff。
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
              ? "正在加载上下文…"
              : row.direction === "up"
                ? `向上展开 ${row.maxLines} 行`
                : `向下展开 ${row.maxLines} 行`}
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

      case "context_line":
        return (
          <div className="grid grid-cols-[48px_18px_1fr] pr-4 font-mono-code text-[12px] leading-[1.62] bg-[#FAFBFD] text-[#4E5969]">
            <span className="text-right pr-2.5 select-none text-[11px] text-[#A1A1AA]">
              {row.line.line_number}
            </span>
            <span className="text-center select-none"> </span>
            <HighlightedCode filePath={row.filePath} content={row.line.content} />
          </div>
        );

      case "unified_line": {
        const isFlashing = flashingLineSet.has(row.lineKey);
        const isDel = row.line.kind === "deletion";
        const isAdd = row.line.kind === "addition";
        const displayLineNo = isDel
          ? row.line.old_line
          : row.line.new_line ?? row.line.old_line;
        const sign = isAdd ? "+" : isDel ? "-" : " ";
        const rowBg = isAdd
          ? "bg-[#F1FBF4] text-[#164E27]"
          : isDel
            ? "bg-[#FFF3F2] text-[#7C1D24]"
            : "bg-white text-[#24292F]";
        const lnColor = isDel ? "text-[#CF222E]/80" : "text-[#A1A1AA]";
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
            className={`grid grid-cols-[48px_18px_1fr] pr-4 font-mono-code text-[12px] leading-[1.62] ${rowBg} ${
              isFlashing ? "diff-line-flash" : ""
            }`}
          >
            <span className={`text-right pr-2.5 select-none text-[11px] ${lnColor}`}>
              {displayLineNo ?? ""}
            </span>
            <span className="text-center select-none font-semibold">{sign}</span>
            <HighlightedCode filePath={row.filePath} content={row.line.content} />
          </div>
        );
      }

      case "split_line": {
        const leftFlash = row.leftLineKey
          ? flashingLineSet.has(row.leftLineKey)
          : false;
        const rightFlash = row.rightLineKey
          ? flashingLineSet.has(row.rightLineKey)
          : false;
        const left = row.pair.left;
        const right = row.pair.right;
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
          <div className="grid grid-cols-2 font-mono-code text-[12px] leading-[1.62] border-b border-black/[0.025]">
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
              data-flashing={leftFlash ? "true" : undefined}
              className={`grid grid-cols-[40px_14px_1fr] pr-2 border-r border-black/[0.06] min-w-0 overflow-x-auto ${leftBg} ${
                leftFlash ? "diff-line-flash" : ""
              }`}
            >
              <span className={`text-right pr-2 select-none text-[11px] ${left?.line.kind === "deletion" ? "text-[#CF222E]/80" : "text-[#A1A1AA]"}`}>
                {left?.line.old_line ?? ""}
              </span>
              <span className="text-center select-none font-semibold">
                {left?.line.kind === "deletion" ? "-" : " "}
              </span>
              {left ? (
                <HighlightedCode filePath={row.filePath} content={left.line.content} />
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
              data-flashing={rightFlash ? "true" : undefined}
              className={`grid grid-cols-[40px_14px_1fr] pr-2 min-w-0 overflow-x-auto ${rightBg} ${
                rightFlash ? "diff-line-flash" : ""
              }`}
            >
              <span className="text-right pr-2 select-none text-[11px] text-[#A1A1AA]">
                {right?.line.new_line ?? ""}
              </span>
              <span className="text-center select-none font-semibold">
                {right?.line.kind === "addition" ? "+" : " "}
              </span>
              {right ? (
                <HighlightedCode filePath={row.filePath} content={right.line.content} />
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
    <section className="rounded-[10px] bg-[#F7F7F9] border border-black/[0.06] overflow-hidden">
      <div className="px-4 py-2.5 hairline-b bg-white/85 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2.5">
          {diffViewMode !== "range-diff" && (
            <button
              type="button"
              aria-label="收起或展开文件树"
              className="p-1 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
              onClick={toggleFileTree}
            >
              <PanelLeft className="w-3.5 h-3.5" />
            </button>
          )}
          <div role="group" aria-label="Diff 视图模式" className="seg-track">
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
              <span aria-label="已阅进度">
                已阅 {viewedCount} / {files.length}
              </span>
              <div className="w-16 h-1.5 rounded-full bg-black/[0.07] overflow-hidden">
                <div
                  className="h-full bg-[#34C759] transition-all"
                  style={{ width: `${viewedPct}%` }}
                />
              </div>
            </div>
          )}
        </div>

        {activeTarget && (
          <div
            aria-label="当前导航目标"
            className="flex items-center gap-2 text-[12px] text-[#6E6E73] bg-white px-2.5 py-0.5 rounded-[6px] border border-black/[0.06] max-w-[45%]"
          >
            <span className="truncate font-medium text-[#1D1D1F]">
              {activeTarget.label}
            </span>
            {activeTarget.subtitle && (
              <span className="font-mono-code text-[11px] text-[#86868B] shrink-0">
                {activeTarget.subtitle}
              </span>
            )}
            <span className="font-mono-code text-[11px] text-[#86868B] shrink-0 tabular-nums">
              {clampedTargetIdx + 1} / {navigationTargets.length}
            </span>
          </div>
        )}
      </div>

      {activeJump && jumpResolution?.status === "matched" && (
        <div
          key={activeJump.nonce}
          aria-label="代码定位高亮"
          className="px-4 py-2 hairline-b bg-[#0071E3]/[0.06] flex items-center justify-between gap-2 text-[12px]"
        >
          <span className="font-mono-code text-[#0058B3]">
            已定位：{formatJumpLocation(activeJump.anchor)}
          </span>
          <button
            type="button"
            aria-label="清除定位高亮"
            className="text-[#6E6E73] hover:text-[#1D1D1F] cursor-pointer"
            onClick={onClearJump}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      )}

      {isLoading && (
        <div className="px-5 py-10 text-center text-[12.5px] text-[#86868B]">
          正在加载 Diff…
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
        <div className="flex min-h-[260px] max-h-[70vh]">
          {!fileTreeCollapsed && files.length > 0 && (
            <aside
              aria-label="改动文件树"
              className="w-[230px] shrink-0 border-r border-black/[0.06] bg-[#FAFAFC] p-2 overflow-y-auto"
            >
              <FileTreeBranch
                nodes={treeNodes}
                depth={0}
                collapsedDirs={collapsedDirs}
                onToggleDir={handleToggleDir}
                onSelectFile={handleSelectFile}
                onToggleViewed={(path, viewed) =>
                  onToggleViewed(revision, path, viewed)
                }
              />
            </aside>
          )}

          <div
            ref={scrollParentRef}
            aria-label="Diff 代码区"
            className="flex-1 min-w-0 overflow-auto bg-white"
          >
            {flattened.rows.length === 0 ? (
              <div className="px-5 py-10 text-center text-[12.5px] text-[#6E6E73]">
                当前版本暂无可显示的 Diff 内容。
              </div>
            ) : useFallbackRender ? (
              <div>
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
        </div>
      )}
    </section>
  );
}
