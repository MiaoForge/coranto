import { tr } from "../i18n";
import type {
  DiffContextLineDto,
  DiffFileDto,
  DiffLineDto,
  UnavailableReason,
} from "../generated";
import type { DiffViewMode } from "../store/uiStore";
import { diffLineKey } from "./discussion";
import type { MarginCommentDraft } from "./marginLayout";

export interface InlineAnnotationSlot {
  drafts: MarginCommentDraft[];
  hasComposer: boolean;
}

export interface DiffDirNode {
  kind: "dir";
  name: string;
  path: string;
  children: DiffTreeNode[];
}

export interface DiffFileNode {
  kind: "file";
  name: string;
  path: string;
  fileIndex: number;
  file: DiffFileDto;
}

export type DiffTreeNode = DiffDirNode | DiffFileNode;

/**
 * Builds a deterministic nested directory tree for the collapsible Diff file sidebar.
 */
export function buildFileDirectoryTree(
  files: ReadonlyArray<DiffFileDto>,
): DiffTreeNode[] {
  const root: DiffDirNode = {
    kind: "dir",
    name: "",
    path: "",
    children: [],
  };

  for (let fileIndex = 0; fileIndex < files.length; fileIndex += 1) {
    const file = files[fileIndex];
    if (!file) {
      continue;
    }
    const parts = file.display_path.split("/").filter((p) => p.length > 0);
    if (parts.length === 0) {
      continue;
    }

    let current = root;
    let runningPath = "";
    for (let i = 0; i < parts.length - 1; i += 1) {
      const seg = parts[i]!;
      runningPath = runningPath ? `${runningPath}/${seg}` : seg;
      let existing = current.children.find(
        (child): child is DiffDirNode =>
          child.kind === "dir" && child.name === seg,
      );
      if (!existing) {
        existing = {
          kind: "dir",
          name: seg,
          path: runningPath,
          children: [],
        };
        current.children.push(existing);
      }
      current = existing;
    }

    const fileName = parts[parts.length - 1]!;
    current.children.push({
      kind: "file",
      name: fileName,
      path: file.display_path,
      fileIndex,
      file,
    });
  }

  const sortNode = (dir: DiffDirNode) => {
    dir.children.sort((a, b) => {
      if (a.kind !== b.kind) {
        return a.kind === "dir" ? -1 : 1;
      }
      return a.name.localeCompare(b.name);
    });
    for (const child of dir.children) {
      if (child.kind === "dir") {
        sortNode(child);
      }
    }
  };
  sortNode(root);
  return root.children;
}

export interface SplitRowPair {
  left: { line: DiffLineDto; lineIndex: number } | null;
  right: { line: DiffLineDto; lineIndex: number } | null;
}

/**
 * Pairs contiguous deletion/addition blocks side-by-side for Split view,
 * inserting empty spacer cells when counts differ while preserving exact line numbers.
 */
export function buildSplitRows(lines: ReadonlyArray<DiffLineDto>): SplitRowPair[] {
  const out: SplitRowPair[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    if (!line) {
      i += 1;
      continue;
    }
    if (line.kind === "context") {
      out.push({
        left: { line, lineIndex: i },
        right: { line, lineIndex: i },
      });
      i += 1;
      continue;
    }

    const dels: Array<{ line: DiffLineDto; lineIndex: number }> = [];
    const adds: Array<{ line: DiffLineDto; lineIndex: number }> = [];
    while (i < lines.length && lines[i]?.kind === "deletion") {
      dels.push({ line: lines[i]!, lineIndex: i });
      i += 1;
    }
    while (i < lines.length && lines[i]?.kind === "addition") {
      adds.push({ line: lines[i]!, lineIndex: i });
      i += 1;
    }
    const maxLen = Math.max(dels.length, adds.length);
    for (let j = 0; j < maxLen; j += 1) {
      out.push({
        left: dels[j] ?? null,
        right: adds[j] ?? null,
      });
    }
  }

  return out;
}

export interface HunkExpandedContext {
  topLines: DiffContextLineDto[];
  bottomLines: DiffContextLineDto[];
  topHasMore: boolean;
  bottomHasMore: boolean;
  topError?: string;
  bottomError?: string;
}

export function hunkContextKey(fileIndex: number, hunkIndex: number): string {
  return `${fileIndex}:${hunkIndex}`;
}

export function formatUnavailableReason(reason?: UnavailableReason): string {
  switch (reason) {
    case "local_repo_unset":
      return tr("未配置本地 Git 仓库路径");
    case "local_repo_missing":
      return tr("本地 Git 仓库路径不存在");
    case "not_git_repository":
      return tr("配置路径不是有效的 Git 仓库");
    case "missing_git_objects":
      return tr("本地缺少所需的 Git 对象");
    case "binary_file":
      return tr("二进制文件不支持展开上下文");
    case "file_too_large":
      return tr("文件超过上下文展开体积上限");
    case "side_unavailable":
      return tr("当前变更侧不存在该文件");
    case "missing_range_metadata":
      return tr("缺少可用的基线或版本提交元数据");
    case "invalid_revision":
      return tr("无效的版本标识");
    case "git_command_failed":
      return tr("只读 git 命令执行失败");
    default:
      return tr("当前不可用");
  }
}

export type VirtualDiffRow =
  | {
      kind: "file_header";
      key: string;
      fileIndex: number;
      file: DiffFileDto;
      collapsed: boolean;
    }
  | {
      kind: "binary_notice";
      key: string;
      fileIndex: number;
    }
  | {
      kind: "hunk_header";
      key: string;
      fileIndex: number;
      hunkIndex: number;
      header: string;
    }
  | {
      kind: "expand_control";
      key: string;
      fileIndex: number;
      hunkIndex: number;
      direction: "up" | "down";
      file: DiffFileDto;
      anchorLine: number;
      maxLines: number;
      minLine: number;
      maxLine?: number;
      loading: boolean;
    }
  | {
      kind: "context_notice";
      key: string;
      fileIndex: number;
      hunkIndex: number;
      message: string;
    }
  | {
      kind: "context_line";
      key: string;
      fileIndex: number;
      hunkIndex: number;
      contextGroup: "top" | "bottom";
      contextLineIndex: number;
      filePath: string;
      line: DiffContextLineDto;
    }
  | {
      kind: "unified_line";
      key: string;
      lineKey: string;
      fileIndex: number;
      hunkIndex: number;
      lineIndex: number;
      filePath: string;
      line: DiffLineDto;
    }
  | {
      kind: "inline_draft";
      key: string;
      lineKey: string;
      fileIndex: number;
      hunkIndex: number;
      draft: MarginCommentDraft;
    }
  | {
      kind: "inline_composer";
      key: string;
      lineKey: string;
      fileIndex: number;
      hunkIndex: number;
    }
  | {
      kind: "split_line";
      key: string;
      leftLineKey?: string;
      rightLineKey?: string;
      fileIndex: number;
      hunkIndex: number;
      filePath: string;
      pair: SplitRowPair;
    };

export interface FlattenedDiffResult {
  rows: VirtualDiffRow[];
  fileIndexToRowIndex: Map<number, number>;
  lineKeyToRowIndex: Map<string, number>;
}

export function flattenDiffRows(
  files: ReadonlyArray<DiffFileDto>,
  mode: Exclude<DiffViewMode, "range-diff">,
  collapsedFileIndices: ReadonlySet<number>,
  expandedByHunk: Readonly<Record<string, HunkExpandedContext>>,
  loadingContextKeys: ReadonlySet<string>,
  inlineByLineKey?: ReadonlyMap<string, InlineAnnotationSlot>,
): FlattenedDiffResult {
  const rows: VirtualDiffRow[] = [];
  const fileIndexToRowIndex = new Map<number, number>();
  const lineKeyToRowIndex = new Map<string, number>();

  for (let fIdx = 0; fIdx < files.length; fIdx += 1) {
    const file = files[fIdx];
    if (!file) {
      continue;
    }
    const collapsed = collapsedFileIndices.has(fIdx);
    fileIndexToRowIndex.set(fIdx, rows.length);
    rows.push({
      kind: "file_header",
      key: `file:${fIdx}:${file.display_path}`,
      fileIndex: fIdx,
      file,
      collapsed,
    });

    if (collapsed) {
      continue;
    }

    if (file.status === "binary") {
      rows.push({
        kind: "binary_notice",
        key: `bin:${fIdx}`,
        fileIndex: fIdx,
      });
      continue;
    }

    for (let hIdx = 0; hIdx < file.hunks.length; hIdx += 1) {
      const hunk = file.hunks[hIdx];
      if (!hunk) {
        continue;
      }
      const ctxKey = hunkContextKey(fIdx, hIdx);
      const ctx = expandedByHunk[ctxKey];

      rows.push({
        kind: "hunk_header",
        key: `hunk:${fIdx}:${hIdx}`,
        fileIndex: fIdx,
        hunkIndex: hIdx,
        header: hunk.header,
      });

      const prevHunk = hIdx > 0 ? file.hunks[hIdx - 1] : undefined;
      const prevHunkEnd = prevHunk
        ? prevHunk.new_start + Math.max(prevHunk.new_lines, 1) - 1
        : 0;
      const prevCtxKey = hIdx > 0 ? hunkContextKey(fIdx, hIdx - 1) : null;
      const prevBottom = prevCtxKey ? expandedByHunk[prevCtxKey]?.bottomLines : undefined;
      const prevBottomLast =
        prevBottom && prevBottom.length > 0
          ? prevBottom[prevBottom.length - 1]!.line_number
          : prevHunkEnd;
      const minAllowedTop = prevBottomLast + 1;
      const earliestNew = ctx?.topLines[0]?.line_number ?? hunk.new_start;
      const remainingUp = Math.max(0, earliestNew - minAllowedTop);
      const canExpandUp =
        file.status !== "added" &&
        remainingUp > 0 &&
        (ctx?.topHasMore ?? true);

      if (canExpandUp) {
        const upBusy =
          loadingContextKeys.has(`${ctxKey}:up`) ||
          (prevCtxKey !== null && loadingContextKeys.has(`${prevCtxKey}:down`));
        rows.push({
          kind: "expand_control",
          key: `exp-up:${fIdx}:${hIdx}`,
          fileIndex: fIdx,
          hunkIndex: hIdx,
          direction: "up",
          file,
          anchorLine: earliestNew - 1,
          maxLines: Math.min(20, remainingUp),
          minLine: minAllowedTop,
          maxLine: earliestNew - 1,
          loading: upBusy,
        });
      }

      if (ctx?.topError) {
        rows.push({
          kind: "context_notice",
          key: `ctx-err-top:${fIdx}:${hIdx}`,
          fileIndex: fIdx,
          hunkIndex: hIdx,
          message: ctx.topError,
        });
      }

      if (ctx?.topLines) {
        for (let cIdx = 0; cIdx < ctx.topLines.length; cIdx += 1) {
          const cLine = ctx.topLines[cIdx]!;
          rows.push({
            kind: "context_line",
            key: `ctx-top:${fIdx}:${hIdx}:${cLine.line_number}`,
            fileIndex: fIdx,
            hunkIndex: hIdx,
            contextGroup: "top",
            contextLineIndex: cIdx,
            filePath: file.display_path,
            line: cLine,
          });
        }
      }

      if (mode === "unified") {
        for (let lIdx = 0; lIdx < hunk.lines.length; lIdx += 1) {
          const line = hunk.lines[lIdx];
          if (!line) {
            continue;
          }
          const lk = diffLineKey(fIdx, hIdx, lIdx);
          lineKeyToRowIndex.set(lk, rows.length);
          rows.push({
            kind: "unified_line",
            key: `u:${lk}`,
            lineKey: lk,
            fileIndex: fIdx,
            hunkIndex: hIdx,
            lineIndex: lIdx,
            filePath: file.display_path,
            line,
          });
          const slot = inlineByLineKey?.get(lk);
          if (slot) {
            for (const draft of slot.drafts) {
              rows.push({
                kind: "inline_draft",
                key: `draft:${draft.id}`,
                lineKey: lk,
                fileIndex: fIdx,
                hunkIndex: hIdx,
                draft,
              });
            }
            if (slot.hasComposer) {
              rows.push({
                kind: "inline_composer",
                key: `composer:${lk}`,
                lineKey: lk,
                fileIndex: fIdx,
                hunkIndex: hIdx,
              });
            }
          }
        }
      } else {
        const splitPairs = buildSplitRows(hunk.lines);
        for (let pIdx = 0; pIdx < splitPairs.length; pIdx += 1) {
          const pair = splitPairs[pIdx]!;
          const leftLk = pair.left
            ? diffLineKey(fIdx, hIdx, pair.left.lineIndex)
            : undefined;
          const rightLk = pair.right
            ? diffLineKey(fIdx, hIdx, pair.right.lineIndex)
            : undefined;
          if (leftLk) {
            lineKeyToRowIndex.set(leftLk, rows.length);
          }
          if (rightLk) {
            lineKeyToRowIndex.set(rightLk, rows.length);
          }
          rows.push({
            kind: "split_line",
            key: `s:${fIdx}:${hIdx}:${pIdx}`,
            leftLineKey: leftLk,
            rightLineKey: rightLk,
            fileIndex: fIdx,
            hunkIndex: hIdx,
            filePath: file.display_path,
            pair,
          });
          if (inlineByLineKey) {
            const seenDraftIds = new Set<string>();
            const seenComposerKeys = new Set<string>();
            const sideKeys: string[] = [];
            if (leftLk) {
              sideKeys.push(leftLk);
            }
            if (rightLk && rightLk !== leftLk) {
              sideKeys.push(rightLk);
            }
            for (const lk of sideKeys) {
              const slot = inlineByLineKey.get(lk);
              if (!slot) {
                continue;
              }
              for (const draft of slot.drafts) {
                if (seenDraftIds.has(draft.id)) {
                  continue;
                }
                seenDraftIds.add(draft.id);
                rows.push({
                  kind: "inline_draft",
                  key: `draft:${draft.id}`,
                  lineKey: lk,
                  fileIndex: fIdx,
                  hunkIndex: hIdx,
                  draft,
                });
              }
              if (slot.hasComposer && !seenComposerKeys.has(lk)) {
                seenComposerKeys.add(lk);
                rows.push({
                  kind: "inline_composer",
                  key: `composer:${lk}`,
                  lineKey: lk,
                  fileIndex: fIdx,
                  hunkIndex: hIdx,
                });
              }
            }
          }
        }
      }

      if (ctx?.bottomLines) {
        for (let cIdx = 0; cIdx < ctx.bottomLines.length; cIdx += 1) {
          const cLine = ctx.bottomLines[cIdx]!;
          rows.push({
            kind: "context_line",
            key: `ctx-bot:${fIdx}:${hIdx}:${cLine.line_number}`,
            fileIndex: fIdx,
            hunkIndex: hIdx,
            contextGroup: "bottom",
            contextLineIndex: cIdx,
            filePath: file.display_path,
            line: cLine,
          });
        }
      }

      if (ctx?.bottomError) {
        rows.push({
          kind: "context_notice",
          key: `ctx-err-bot:${fIdx}:${hIdx}`,
          fileIndex: fIdx,
          hunkIndex: hIdx,
          message: ctx.bottomError,
        });
      }

      const hunkEndLine = hunk.new_start + Math.max(hunk.new_lines, 1) - 1;
      const latestNew =
        ctx?.bottomLines[ctx.bottomLines.length - 1]?.line_number ??
        hunkEndLine;
      const nextHunk = hIdx + 1 < file.hunks.length ? file.hunks[hIdx + 1] : undefined;
      const nextCtxKey = nextHunk ? hunkContextKey(fIdx, hIdx + 1) : null;
      const nextTop = nextCtxKey ? expandedByHunk[nextCtxKey]?.topLines : undefined;
      const nextTopFirst =
        nextTop && nextTop.length > 0
          ? nextTop[0]!.line_number
          : nextHunk?.new_start;
      const maxAllowedBottom =
        nextTopFirst !== undefined ? nextTopFirst - 1 : undefined;
      const remainingDown =
        maxAllowedBottom !== undefined
          ? Math.max(0, maxAllowedBottom - latestNew)
          : 20;
      const canExpandDown =
        file.status !== "deleted" &&
        (maxAllowedBottom === undefined || remainingDown > 0) &&
        (ctx?.bottomHasMore ?? true);

      if (canExpandDown) {
        const downBusy =
          loadingContextKeys.has(`${ctxKey}:down`) ||
          (nextCtxKey !== null && loadingContextKeys.has(`${nextCtxKey}:up`));
        rows.push({
          kind: "expand_control",
          key: `exp-down:${fIdx}:${hIdx}`,
          fileIndex: fIdx,
          hunkIndex: hIdx,
          direction: "down",
          file,
          anchorLine: latestNew + 1,
          maxLines: Math.min(20, remainingDown),
          minLine: latestNew + 1,
          maxLine: maxAllowedBottom,
          loading: downBusy,
        });
      }
    }
  }

  return { rows, fileIndexToRowIndex, lineKeyToRowIndex };
}
