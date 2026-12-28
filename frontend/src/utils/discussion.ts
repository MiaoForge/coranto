import type {
  DiffFileDto,
  DiffLineDto,
  DiscussionMessageDto,
  FileLineRef,
  ItemDiffResponse,
  ProtocolKind,
} from "../generated";
import type { CodeAnchor, ReplyTarget } from "../store/uiStore";

/**
 * Shared protocol-accurate `ReplyTarget` builder used by both `DiscussionTab`
 * and `DiffTab` right-margin cards. Never injects `@Author:` in Mailing List mode.
 */
export function buildReplyTargetFromMessage(
  protocol: ProtocolKind,
  itemId: string,
  latestRevision: string,
  msg: DiscussionMessageDto,
  anchorOverride?: {
    filePath: string;
    side: "old" | "new";
    startLine: number;
    endLine?: number;
  },
): ReplyTarget {
  const authorLabel =
    protocol === "github_pr" && msg.author_login
      ? `@${msg.author_login}`
      : msg.author_address
        ? `${msg.author_name} <${msg.author_address}>`
        : msg.author_name;

  return {
    protocol,
    itemId,
    revision: msg.revision ?? latestRevision,
    floorId: msg.id,
    authorLabel,
    targetMessageId: msg.message_id,
    replyToAddress: msg.author_address,
    subject: msg.subject,
    threadId: msg.thread_id,
    authorLogin: protocol === "github_pr" ? msg.author_login : undefined,
    filePath: anchorOverride?.filePath ?? msg.file_path,
    side: anchorOverride?.side ?? normalizeDiffSide(msg.diff_side),
    startLine: anchorOverride?.startLine ?? msg.start_line,
    endLine: anchorOverride?.endLine ?? msg.end_line,
  };
}

export function normalizeDiffSide(raw?: string): "old" | "new" | undefined {
  if (raw === "LEFT" || raw === "old") {
    return "old";
  }
  if (raw === "RIGHT" || raw === "new") {
    return "new";
  }
  return undefined;
}

export function normalizeRepoPath(raw: string): string {
  return raw.replace(/^\.\//, "");
}

export function formatFileRefLabel(ref: FileLineRef): string {
  return ref.end_line !== undefined && ref.end_line !== ref.start_line
    ? `${ref.path}:${ref.start_line}-${ref.end_line}`
    : `${ref.path}:${ref.start_line}`;
}

/**
 * Iterative (stack-safe) descendant counter for deep discussion trees.
 * Handles 10,000+ node chains without recursion or stack overflow.
 */
export function computeHiddenDescendantCounts(
  messages: ReadonlyArray<DiscussionMessageDto>,
): Map<string, number> {
  const childrenByParent = new Map<string, string[]>();
  for (const msg of messages) {
    if (msg.parent_id) {
      const existing = childrenByParent.get(msg.parent_id);
      if (existing) {
        existing.push(msg.id);
      } else {
        childrenByParent.set(msg.parent_id, [msg.id]);
      }
    }
  }

  const counts = new Map<string, number>();
  const visiting = new Set<string>();

  for (const rootMsg of messages) {
    if (counts.has(rootMsg.id)) {
      continue;
    }
    const stack: Array<{ id: string; expanded: boolean }> = [
      { id: rootMsg.id, expanded: false },
    ];
    while (stack.length > 0) {
      const frame = stack.pop();
      if (!frame) {
        continue;
      }
      if (frame.expanded) {
        let total = 0;
        const children = childrenByParent.get(frame.id) ?? [];
        for (const childId of children) {
          total += 1 + (counts.get(childId) ?? 0);
        }
        visiting.delete(frame.id);
        counts.set(frame.id, total);
        continue;
      }
      if (counts.has(frame.id) || visiting.has(frame.id)) {
        continue;
      }
      visiting.add(frame.id);
      stack.push({ id: frame.id, expanded: true });
      const children = childrenByParent.get(frame.id) ?? [];
      for (const childId of children) {
        if (!counts.has(childId) && !visiting.has(childId)) {
          stack.push({ id: childId, expanded: false });
        }
      }
    }
  }

  return counts;
}

export type BodySegment =
  | { kind: "text"; text: string }
  | { kind: "ref"; text: string; ref: FileLineRef };

const LEADING_PUNCT_RE = /^[()[\]<>"'`,;!?]+/;
const TRAILING_PUNCT_RE = /[()[\]<>"'`,.;!?]+$/;

/**
 * Token-boundary splitter that converts ONLY standalone/punctuated `file:line`
 * tokens matching extracted `file_refs` into clickable segments, leaving URLs
 * (`https://example.org/src/a.rs:12`) and malformed suffixes (`src/a.rs:12oops`)
 * as plain text.
 */
export function splitBodyWithFileLinks(
  body: string,
  refs: ReadonlyArray<FileLineRef>,
): BodySegment[] {
  if (refs.length === 0) {
    return [{ kind: "text", text: body }];
  }

  const refByToken = new Map<string, FileLineRef>();
  for (const ref of refs) {
    refByToken.set(formatFileRefLabel(ref), ref);
  }

  const segments: BodySegment[] = [];
  const pushText = (text: string) => {
    if (!text) {
      return;
    }
    const last = segments[segments.length - 1];
    if (last && last.kind === "text") {
      last.text += text;
    } else {
      segments.push({ kind: "text", text });
    }
  };

  // Match whitespace runs and non-whitespace tokens preserving exact spacing.
  const tokenRegex = /(\s+|\S+)/g;
  let match: RegExpExecArray | null;
  while ((match = tokenRegex.exec(body)) !== null) {
    const raw = match[0];
    if (/^\s+$/.test(raw)) {
      pushText(raw);
      continue;
    }
    const lower = raw.toLowerCase();
    if (
      lower.includes("://") ||
      lower.startsWith("mailto:") ||
      lower.startsWith("www.") ||
      raw.includes("@")
    ) {
      pushText(raw);
      continue;
    }

    const leadMatch = LEADING_PUNCT_RE.exec(raw);
    const lead = leadMatch ? leadMatch[0] : "";
    const afterLead = raw.slice(lead.length);
    const trailMatch = TRAILING_PUNCT_RE.exec(afterLead);
    const trail = trailMatch ? trailMatch[0] : "";
    const core = afterLead.slice(0, afterLead.length - trail.length);

    const normalizedCore = core.startsWith("./") ? core.slice(2) : core;
    const matchedRef = refByToken.get(normalizedCore);
    if (!matchedRef) {
      pushText(raw);
      continue;
    }

    pushText(lead);
    segments.push({ kind: "ref", text: core, ref: matchedRef });
    pushText(trail);
  }

  return segments;
}

export function diffLineKey(
  fileIndex: number,
  hunkIndex: number,
  lineIndex: number,
): string {
  return `${fileIndex}:${hunkIndex}:${lineIndex}`;
}

export type DiffAnchorResolution =
  | {
      status: "loading";
    }
  | {
      status: "revision_mismatch";
    }
  | {
      status: "matched";
      file: DiffFileDto;
      fileIndex: number;
      lineKeys: string[];
      primaryLineKey: string;
    }
  | {
      status: "missing_line";
      file: DiffFileDto;
      fileIndex: number;
    }
  | {
      status: "missing_file";
    };

function lineMatchesAnchor(
  line: DiffLineDto,
  anchor: CodeAnchor,
): boolean {
  const lineNo =
    anchor.side === "old"
      ? line.old_line
      : anchor.side === "new"
        ? line.new_line
        : line.new_line ?? line.old_line;
  if (lineNo === undefined) {
    return false;
  }
  const end = anchor.endLine ?? anchor.startLine;
  return lineNo >= anchor.startLine && lineNo <= end;
}

function findPreferredMatchingLineKeys(
  file: DiffFileDto,
  fileIndex: number,
  anchor: CodeAnchor,
): string[] {
  if (anchor.side) {
    return findMatchingLineKeys(file, fileIndex, anchor);
  }
  const newKeys = findMatchingLineKeys(file, fileIndex, {
    ...anchor,
    side: "new",
  });
  if (newKeys.length > 0) {
    return newKeys;
  }
  return findMatchingLineKeys(file, fileIndex, {
    ...anchor,
    side: "old",
  });
}

function findMatchingLineKeys(
  file: DiffFileDto,
  fileIndex: number,
  anchor: CodeAnchor,
): string[] {
  const matchedKeys: string[] = [];
  for (let hIdx = 0; hIdx < file.hunks.length; hIdx += 1) {
    const hunk = file.hunks[hIdx];
    if (!hunk) {
      continue;
    }
    for (let lIdx = 0; lIdx < hunk.lines.length; lIdx += 1) {
      const line = hunk.lines[lIdx];
      if (line && lineMatchesAnchor(line, anchor)) {
        matchedKeys.push(diffLineKey(fileIndex, hIdx, lIdx));
      }
    }
  }
  return matchedKeys;
}

/**
 * Resolves a `CodeAnchor` strictly against actual parsed diff files and hunk lines
 * in `ItemDiffResponse` for the exact matching revision (never matching stale
 * revisions or guessing from unrelated patch indices).
 *
 * When `anchor.side` is omitted, prefers `new` side matches (additions/context)
 * over `old` side matches (deletions) on replacement lines so deep-links from
 * Discussion and right-margin anchors always agree.
 */
export function resolveDiffAnchor(
  diff: ItemDiffResponse | null,
  anchor: CodeAnchor,
): DiffAnchorResolution {
  if (!diff) {
    return { status: "loading" };
  }
  if (diff.revision !== anchor.revision) {
    return { status: "revision_mismatch" };
  }
  if (diff.files.length === 0) {
    return { status: "missing_file" };
  }

  const normalizedAnchorPath = normalizeRepoPath(anchor.filePath);
  const matchingFiles: Array<{ file: DiffFileDto; fileIndex: number }> = [];

  for (let i = 0; i < diff.files.length; i += 1) {
    const file = diff.files[i];
    if (!file) {
      continue;
    }
    const candidates = [file.display_path, file.new_path, file.old_path];
    if (
      candidates.some(
        (p) => p !== undefined && normalizeRepoPath(p) === normalizedAnchorPath,
      )
    ) {
      matchingFiles.push({ file, fileIndex: i });
    }
  }

  if (matchingFiles.length === 0) {
    return { status: "missing_file" };
  }

  // If the anchor carries an explicit messageId or patchIndex matching one of
  // the same-path candidates, prefer that exact patch candidate.
  const explicitCandidate =
    matchingFiles.find(
      (m) => anchor.messageId !== undefined && m.file.message_id === anchor.messageId,
    ) ??
    matchingFiles.find(
      (m) => anchor.patchIndex !== undefined && m.file.patch_index === anchor.patchIndex,
    );

  if (explicitCandidate) {
    const lineKeys = findPreferredMatchingLineKeys(
      explicitCandidate.file,
      explicitCandidate.fileIndex,
      anchor,
    );
    if (lineKeys.length > 0) {
      return {
        status: "matched",
        file: explicitCandidate.file,
        fileIndex: explicitCandidate.fileIndex,
        lineKeys,
        primaryLineKey: lineKeys[0]!,
      };
    }
    return {
      status: "missing_line",
      file: explicitCandidate.file,
      fileIndex: explicitCandidate.fileIndex,
    };
  }

  // Otherwise scan ALL same-path candidates so an unnumbered reply referencing
  // `src/a.rs:12` matches Patch 2 even when Patch 1 only touched line 3.
  const sidesToTry: ReadonlyArray<"new" | "old"> = anchor.side
    ? [anchor.side]
    : ["new", "old"];
  for (const side of sidesToTry) {
    for (const candidate of matchingFiles) {
      const lineKeys = findMatchingLineKeys(
        candidate.file,
        candidate.fileIndex,
        { ...anchor, side },
      );
      if (lineKeys.length > 0) {
        return {
          status: "matched",
          file: candidate.file,
          fileIndex: candidate.fileIndex,
          lineKeys,
          primaryLineKey: lineKeys[0]!,
        };
      }
    }
  }

  const fallback = matchingFiles[0]!;
  return {
    status: "missing_line",
    file: fallback.file,
    fileIndex: fallback.fileIndex,
  };
}
