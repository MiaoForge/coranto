import { diffLines } from "diff";
import type { DiffFileDto, DiffFileStatus, DiffHunkDto } from "../generated";

export type GitBadgeKind = "modified" | "added" | "untracked" | "deleted" | "renamed";

export interface GitDecoration {
  kind: GitBadgeKind;
  /** Single-letter VS Code style badge: M, A, U, D, R */
  badge: "M" | "A" | "U" | "D" | "R";
  /** Text color class for filenames and badges */
  textClass: string;
  /** Dot color class for parent folder indicators */
  dotClass: string;
  /** Human-readable status label for tooltips */
  title: string;
}

export interface GitStatusIndex {
  files: Map<string, GitDecoration>;
  folders: Map<string, GitDecoration>;
  unstagedByPath: Map<string, DiffFileDto>;
  stagedByPath: Map<string, DiffFileDto>;
}

const DECORATIONS: Record<GitBadgeKind, GitDecoration> = {
  modified: {
    kind: "modified",
    badge: "M",
    textClass: "text-[#9A6700]",
    dotClass: "bg-[#D97706]",
    title: "Modified",
  },
  added: {
    kind: "added",
    badge: "A",
    textClass: "text-[#1A7F37]",
    dotClass: "bg-[#16A34A]",
    title: "Added",
  },
  untracked: {
    kind: "untracked",
    badge: "U",
    textClass: "text-[#1A7F37]",
    dotClass: "bg-[#16A34A]",
    title: "Untracked",
  },
  deleted: {
    kind: "deleted",
    badge: "D",
    textClass: "text-[#CF222E]",
    dotClass: "bg-[#DC2626]",
    title: "Deleted",
  },
  renamed: {
    kind: "renamed",
    badge: "R",
    textClass: "text-[#0969DA]",
    dotClass: "bg-[#2563EB]",
    title: "Renamed",
  },
};

const FOLDER_PRIORITY: Record<GitBadgeKind, number> = {
  deleted: 4,
  modified: 3,
  renamed: 2,
  added: 1,
  untracked: 1,
};

function filePathOf(file: DiffFileDto): string {
  return (file.new_path || file.display_path).replace(/^\/+/, "");
}

function kindFromStatus(status: DiffFileStatus, staged: boolean): GitBadgeKind {
  switch (status) {
    case "added":
      return staged ? "added" : "untracked";
    case "deleted":
      return "deleted";
    case "renamed":
      return "renamed";
    case "modified":
    case "binary":
      return "modified";
  }
}

/**
 * Builds fast lookup maps for file badges, rolled-up parent folder indicators,
 * and per-path diff entries from the workbench's staged and unstaged diffs.
 */
export function buildGitStatusIndex(
  unstagedFiles: readonly DiffFileDto[],
  stagedFiles: readonly DiffFileDto[],
): GitStatusIndex {
  const files = new Map<string, GitDecoration>();
  const folders = new Map<string, GitDecoration>();
  const unstagedByPath = new Map<string, DiffFileDto>();
  const stagedByPath = new Map<string, DiffFileDto>();

  for (const file of stagedFiles) {
    const path = filePathOf(file);
    stagedByPath.set(path, file);
    const kind = kindFromStatus(file.status, true);
    files.set(path, DECORATIONS[kind]);
  }

  for (const file of unstagedFiles) {
    const path = filePathOf(file);
    unstagedByPath.set(path, file);
    const existing = files.get(path);
    const kind = kindFromStatus(file.status, false);
    // Keep a staged new file green ("A") even when edited further in the working tree.
    if (existing?.kind === "added" && kind === "modified") {
      continue;
    }
    files.set(path, DECORATIONS[kind]);
  }

  for (const [path, decoration] of files) {
    const parts = path.split("/");
    for (let i = 1; i < parts.length; i++) {
      const folder = parts.slice(0, i).join("/");
      const current = folders.get(folder);
      if (
        !current ||
        FOLDER_PRIORITY[decoration.kind] > FOLDER_PRIORITY[current.kind]
      ) {
        folders.set(folder, decoration);
      }
    }
  }

  return { files, folders, unstagedByPath, stagedByPath };
}

export type GutterChangeKind = "added" | "modified" | "deleted";

export interface GutterLineChange {
  kind: GutterChangeKind;
  startLine: number;
  endLine: number;
  removedLines: string[];
  addedLines: string[];
  /** True when a pure deletion occurred before line 1 of the file. */
  deletedAtTop?: boolean;
}

/**
 * Extracts VS Code style gutter line ranges (added / modified / deleted) from
 * unified diff hunks. Deletions strictly precede additions in each block.
 */
export function extractHunkGutterChanges(
  hunks: readonly DiffHunkDto[],
): GutterLineChange[] {
  const changes: GutterLineChange[] = [];

  for (const hunk of hunks) {
    let lastNewLine = Math.max(0, hunk.new_start - 1);
    let removedLines: string[] = [];
    let addedLines: string[] = [];
    let addStart: number | null = null;
    let addEnd: number | null = null;

    const flush = () => {
      if (addStart !== null && addEnd !== null) {
        changes.push({
          kind: removedLines.length > 0 ? "modified" : "added",
          startLine: addStart,
          endLine: addEnd,
          removedLines,
          addedLines,
        });
      } else if (removedLines.length > 0) {
        const deletedAtTop = lastNewLine === 0;
        const anchor = Math.max(1, lastNewLine);
        changes.push({
          kind: "deleted",
          startLine: anchor,
          endLine: anchor,
          removedLines,
          addedLines: [],
          ...(deletedAtTop ? { deletedAtTop: true } : {}),
        });
      }
      removedLines = [];
      addedLines = [];
      addStart = null;
      addEnd = null;
    };

    for (const line of hunk.lines) {
      if (line.kind === "context") {
        flush();
        if (line.new_line !== undefined) {
          lastNewLine = line.new_line;
        }
      } else if (line.kind === "deletion") {
        if (addStart !== null) {
          flush();
        }
        removedLines.push(line.content);
      } else if (line.kind === "addition") {
        const lineNo = line.new_line ?? lastNewLine + 1;
        if (addStart === null) {
          addStart = lineNo;
        }
        addEnd = lineNo;
        addedLines.push(line.content);
        lastNewLine = lineNo;
      }
    }
    flush();
  }

  return changes;
}

function splitLinesPreserve(text: string): { lines: string[]; trailingNewline: boolean } {
  if (text.length === 0) {
    return { lines: [], trailingNewline: false };
  }
  const trailingNewline = text.endsWith("\n");
  const normalized = trailingNewline ? text.slice(0, -1) : text;
  return { lines: normalized.split("\n"), trailingNewline };
}

function stripTrailingCr(line: string): string {
  return line.endsWith("\r") ? line.slice(0, -1) : line;
}

/**
 * Reconstructs the pre-hunk baseline text by applying unified diff hunks in
 * reverse against `afterText`. Validates every context and addition line
 * against `afterText` and returns `null` if hunks are stale or mismatched.
 */
export function reconstructBeforeText(
  afterText: string,
  hunks: readonly DiffHunkDto[],
): string | null {
  if (hunks.length === 0) {
    return afterText;
  }
  const { lines: afterLines, trailingNewline } = splitLinesPreserve(afterText);
  const sorted = [...hunks].sort((a, b) => a.new_start - b.new_start);
  const result: string[] = [];
  let cursor = 0; // 0-indexed into `afterLines`

  for (const hunk of sorted) {
    const startIdx = Math.max(0, hunk.new_start - 1);
    if (startIdx < cursor || startIdx > afterLines.length) {
      return null;
    }
    while (cursor < startIdx) {
      result.push(afterLines[cursor]!);
      cursor += 1;
    }
    for (const line of hunk.lines) {
      if (line.kind === "context") {
        if (
          cursor >= afterLines.length ||
          stripTrailingCr(afterLines[cursor]!) !== stripTrailingCr(line.content)
        ) {
          return null;
        }
        result.push(afterLines[cursor]!);
        cursor += 1;
      } else if (line.kind === "addition") {
        if (
          cursor >= afterLines.length ||
          stripTrailingCr(afterLines[cursor]!) !== stripTrailingCr(line.content)
        ) {
          return null;
        }
        cursor += 1;
      } else if (line.kind === "deletion") {
        result.push(line.content);
      }
    }
  }

  while (cursor < afterLines.length) {
    result.push(afterLines[cursor]!);
    cursor += 1;
  }

  if (result.length === 0) {
    return "";
  }
  return trailingNewline ? `${result.join("\n")}\n` : result.join("\n");
}

function countDiffPartLines(value: string): number {
  if (value.length === 0) return 0;
  let count = 0;
  for (let i = 0; i < value.length; i++) {
    if (value.charCodeAt(i) === 10) count += 1;
  }
  return value.endsWith("\n") ? count : count + 1;
}

function splitDiffPartLines(value: string): string[] {
  if (value.length === 0) return [];
  const trimmed = value.endsWith("\n") ? value.slice(0, -1) : value;
  return trimmed.split("\n");
}

/**
 * Computes line-level gutter changes between `before` and `after` texts.
 */
export function computeTextGutterChanges(
  before: string,
  after: string,
): GutterLineChange[] {
  if (before === after) {
    return [];
  }
  const parts = diffLines(before, after, { maxEditLength: 1000 });
  if (!parts) {
    return [];
  }
  const changes: GutterLineChange[] = [];
  let newLine = 1;
  let i = 0;

  while (i < parts.length) {
    const part = parts[i]!;
    if (part.removed) {
      const removedLines = splitDiffPartLines(part.value);
      const next = parts[i + 1];
      if (next?.added) {
        const addedLines = splitDiffPartLines(next.value);
        if (addedLines.length > 0) {
          changes.push({
            kind: "modified",
            startLine: newLine,
            endLine: newLine + addedLines.length - 1,
            removedLines,
            addedLines,
          });
          newLine += addedLines.length;
        }
        i += 2;
        continue;
      }
      const deletedAtTop = newLine === 1;
      const anchor = Math.max(1, newLine - 1);
      changes.push({
        kind: "deleted",
        startLine: anchor,
        endLine: anchor,
        removedLines,
        addedLines: [],
        ...(deletedAtTop ? { deletedAtTop: true } : {}),
      });
      i += 1;
      continue;
    }

    if (part.added) {
      const addedLines = splitDiffPartLines(part.value);
      if (addedLines.length > 0) {
        changes.push({
          kind: "added",
          startLine: newLine,
          endLine: newLine + addedLines.length - 1,
          removedLines: [],
          addedLines,
        });
        newLine += addedLines.length;
      }
      i += 1;
      continue;
    }

    newLine += countDiffPartLines(part.value);
    i += 1;
  }

  return changes;
}

/**
 * Computes real-time VS Code style Git gutter changes for an open editor buffer
 * against HEAD (combining staged + unstaged hunks and unsaved editor edits).
 */
export function computeEditorGutterChanges(input: {
  saved: string;
  draft: string;
  unstaged?: DiffFileDto;
  staged?: DiffFileDto;
}): GutterLineChange[] {
  const { saved, draft, unstaged, staged } = input;
  const isNewFile =
    staged?.status === "added" || (!staged && unstaged?.status === "added");

  if (isNewFile) {
    const addedLines = splitDiffPartLines(draft);
    if (addedLines.length === 0) return [];
    return [
      {
        kind: "added",
        startLine: 1,
        endLine: addedLines.length,
        removedLines: [],
        addedLines,
      },
    ];
  }

  // Reconstruct the HEAD baseline from saved disk text + unstaged/staged hunks
  // so both saved Git changes and live unsaved typing show accurate gutter bars.
  let baseline: string | null = saved;
  if (unstaged && unstaged.hunks.length > 0) {
    baseline = reconstructBeforeText(baseline, unstaged.hunks);
  }
  if (baseline !== null && staged && staged.hunks.length > 0) {
    baseline = reconstructBeforeText(baseline, staged.hunks);
  }

  if (baseline !== null) {
    return computeTextGutterChanges(baseline, draft);
  }

  // Cached Git hunks are stale relative to the current disk text; never feed
  // mismatched hunks into revertable gutter decorations. Show only live unsaved edits.
  return draft !== saved ? computeTextGutterChanges(saved, draft) : [];
}
