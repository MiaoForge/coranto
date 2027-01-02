import { tr } from "../../i18n";
import type {
  DiffFileDto,
  NavigationTargetDto,
  RangeDiffEntryStatus,
} from "../../generated";
import {
  type CodeAnchor,
  type DiffViewMode,
} from "../../store/uiStore";
import { diffLineKey, normalizeRepoPath } from "../../utils/discussion";
import {
  type MarginCommentDraft,
} from "../../utils/marginLayout";

export const FALLBACK_WINDOW_SIZE = 120;
export const EMPTY_DRAFTS: MarginCommentDraft[] = [];
export const EMPTY_IDS: string[] = [];
export const EMPTY_EDITS: Record<string, string> = {};

export interface ActiveLineComposer {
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

export function findLineKeyForFileRangeEnd(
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

export function matchFileIndexForTarget(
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

export function matchNavIndexForFile(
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


export function formatJumpLocation(anchor: CodeAnchor): string {
  return anchor.endLine !== undefined && anchor.endLine !== anchor.startLine
    ? `${anchor.filePath}:${anchor.startLine}-${anchor.endLine}`
    : `${anchor.filePath}:${anchor.startLine}`;
}

export function fileStatusBadge(status: DiffFileDto["status"]): {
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

export function rangeStatusBadge(status: RangeDiffEntryStatus): {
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


export const VIEW_MODES: ReadonlyArray<{ id: DiffViewMode; label: string }> = [
  { id: "unified", label: "Unified" },
  { id: "split", label: "Split" },
  { id: "range-diff", label: "range-diff" },
];

