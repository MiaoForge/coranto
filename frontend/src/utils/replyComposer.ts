import type {
  DiffFileDto,
  DiffLineDto,
  DiscussionMessageDto,
  DraftInlineCommentDto,
  ItemDiffResponse,
  ReplyDraftDto,
  SaveReplyDraftRequest,
} from "../generated";
import { normalizeRepoPath } from "./discussion";
import { marginDraftFingerprint } from "./draftQueue";
import type { MarginCommentDraft } from "./marginLayout";

const WRAP_COLS = 72;

export function ensureReSubject(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return "";
  }
  return /^re:/i.test(trimmed) ? trimmed : `Re: ${trimmed}`;
}

export function splitRecipientList(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

/**
 * Soft-wraps plain-text prose paragraphs at 72 columns while leaving quoted
 * lines (`>`), `[...]` trim markers, URLs, and trailer lines untouched.
 */
export function wrap72(text: string): string {
  if (!text) {
    return "";
  }
  return text
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((line) => {
      const trimmedEnd = line.trimEnd();
      const trimmed = trimmedEnd.trim();
      if (
        trimmedEnd.length <= WRAP_COLS ||
        trimmed.startsWith(">") ||
        trimmed === "[...]" ||
        /^https?:\/\/\S+$/i.test(trimmed) ||
        /^[A-Za-z][A-Za-z0-9-]*:\s+\S/.test(trimmed)
      ) {
        return trimmedEnd;
      }
      const leadingWs = trimmedEnd.slice(
        0,
        trimmedEnd.length - trimmedEnd.trimStart().length,
      );
      const maxContent = Math.max(16, WRAP_COLS - leadingWs.length);
      const words = trimmed.split(/\s+/);
      const out: string[] = [];
      let current = "";
      for (const word of words) {
        if (!current) {
          current = word;
        } else if (current.length + 1 + word.length <= maxContent) {
          current = `${current} ${word}`;
        } else {
          out.push(`${leadingWs}${current}`);
          current = word;
        }
      }
      if (current) {
        out.push(`${leadingWs}${current}`);
      }
      return out.join("\n");
    })
    .join("\n");
}

/**
 * Selects the true root/cover/first patch message scoped to `targetRevision`
 * (never picking an older version's cover or the latest comment).
 */
export function findDefaultMlRootMessage(
  messages: ReadonlyArray<DiscussionMessageDto>,
  targetRevision?: string,
): DiscussionMessageDto | null {
  if (messages.length === 0) {
    return null;
  }
  const rev = targetRevision?.trim();
  const versioned = rev
    ? messages.filter((m) => m.revision === rev)
    : messages;
  const pool =
    versioned.length > 0
      ? versioned
      : rev
        ? messages.filter((m) => !m.revision)
        : messages;
  if (pool.length === 0) {
    return null;
  }
  const cover = pool.find(
    (m) => m.patch_index === 0 && !m.parent_id && !m.is_reply,
  );
  if (cover) {
    return cover;
  }
  // Reroll covers (e.g., v2 0/N) may have `parent_id` pointing at v1's cover.
  const rerollCover = pool.find((m) => m.patch_index === 0 && !m.is_reply);
  if (rerollCover) {
    return rerollCover;
  }
  const nonReplies = pool
    .filter((m) => !m.is_reply)
    .sort((a, b) => {
      const pa = a.patch_index ?? Number.MAX_SAFE_INTEGER;
      const pb = b.patch_index ?? Number.MAX_SAFE_INTEGER;
      if (pa !== pb) {
        return pa - pb;
      }
      if (a.sent_at !== b.sent_at) {
        return a.sent_at - b.sent_at;
      }
      return a.id.localeCompare(b.id);
    });
  if (nonReplies[0]) {
    return nonReplies[0];
  }
  const sorted = [...pool].sort((a, b) => {
    if (a.sent_at !== b.sent_at) {
      return a.sent_at - b.sent_at;
    }
    return a.id.localeCompare(b.id);
  });
  return sorted[0] ?? null;
}

/**
 * Quotes the real email body of a targeted participant message (never
 * attributing the entire patch diff to a commenter).
 */
export function buildQuotedMessageBody(msg: DiscussionMessageDto): string {
  const authorLabel = msg.author_name.trim() || msg.author_address || "author";
  const header = `On previous message, ${authorLabel} wrote:`;
  const wrapped = wrap72(msg.body.replace(/\r\n/g, "\n").trim());
  const quoted = wrapped
    .split("\n")
    .map((line) => (line.length === 0 ? ">" : `> ${line}`))
    .join("\n");
  return `${header}\n${quoted}`;
}

export function extractEvidenceSnippet(evidence?: string): string | undefined {
  if (!evidence) {
    return undefined;
  }
  const match = evidence.match(/^[^\s]+:\d+(?:-\d+)?\s{2}(.+)$/);
  const snippet = match?.[1] ?? evidence;
  return snippet.length > 0 ? snippet : undefined;
}

export function marginDraftToInlineComment(
  d: MarginCommentDraft,
  threadId?: string,
): DraftInlineCommentDto {
  const codeContext = d.anchorLineContent ?? extractEvidenceSnippet(d.sourceEvidence);
  return {
    id: d.id,
    file_path: d.filePath,
    diff_side: d.side === "old" ? "LEFT" : "RIGHT",
    start_line: d.startLine,
    end_line: d.endLine > d.startLine ? d.endLine : undefined,
    body: d.body.trim(),
    origin: d.origin,
    source_label: d.sourceLabel,
    thread_id: threadId,
    patch_index: d.patchIndex,
    message_id: d.messageId,
    code_context: codeContext,
  };
}

export function inlineCommentToMarginDraft(
  comment: DraftInlineCommentDto,
  itemId: string,
  revision: string,
  updatedAt: number,
  fallbackIndex = 0,
): MarginCommentDraft {
  const startLine = comment.start_line;
  const endLine =
    comment.end_line !== undefined && comment.end_line >= startLine
      ? comment.end_line
      : startLine;
  return {
    id: comment.id ?? `saved-pr-${fallbackIndex}`,
    itemId,
    revision,
    filePath: comment.file_path,
    side: comment.diff_side === "LEFT" ? "old" : "new",
    startLine,
    endLine,
    patchIndex: comment.patch_index,
    messageId: comment.message_id,
    body: comment.body,
    origin: comment.origin === "ai" ? "ai" : "manual",
    sourceLabel: comment.source_label,
    anchorLineContent: comment.code_context,
    updatedAt,
  };
}

function fileMatchesDraft(file: DiffFileDto, draft: MarginCommentDraft): boolean {
  if (file.display_path !== draft.filePath) {
    return false;
  }
  if (draft.messageId !== undefined && file.message_id !== undefined) {
    return file.message_id === draft.messageId;
  }
  if (draft.patchIndex !== undefined && file.patch_index !== undefined) {
    return file.patch_index === draft.patchIndex;
  }
  return true;
}

function lineNumberForSide(
  line: DiffLineDto,
  side: "old" | "new",
): number | undefined {
  // Context lines carry BOTH `old_line` and `new_line`; strictly match the
  // requested side so `old`-side ranges ending on a context line never drop.
  if (side === "old") {
    return line.old_line;
  }
  return line.new_line;
}

function lineMatchesDraftEnd(
  file: DiffFileDto,
  line: DiffLineDto,
  draft: MarginCommentDraft,
): boolean {
  if (!fileMatchesDraft(file, draft)) {
    return false;
  }
  const num = lineNumberForSide(line, draft.side);
  return num !== undefined && num === draft.endLine;
}

/**
 * Generates the quoted reference block for a Mailing List reply:
 * - When replying to a specific review comment (`targetMessage.is_reply`),
 *   quotes that participant's actual message body (never pretending the whole
 *   patch diff was written by them).
 * - Otherwise quotes the patch diff with inline `>` quotes, optional `[...]`
 *   context trimming, and exact multi-patch + `old`/`new` context-line matching.
 *
 * Strictly NEVER injects `@Author:` prefixes or extra diff boxes.
 */
export function buildMailingListQuoteBlock(params: {
  diff: ItemDiffResponse | null;
  marginDrafts: ReadonlyArray<MarginCommentDraft>;
  trimContext: boolean;
  targetMessage?: DiscussionMessageDto | null;
}): string {
  const { diff, marginDrafts, trimContext, targetMessage } = params;

  if (targetMessage && targetMessage.is_reply) {
    return buildQuotedMessageBody(targetMessage);
  }

  const out: string[] = [];
  if (targetMessage?.author_name) {
    out.push(`On ${targetMessage.author_name}'s patch,`);
  }

  const cleanDraftText = (d: MarginCommentDraft): string =>
    d.body
      .split("\n")
      .filter((l) => !l.trim().startsWith(">"))
      .join("\n")
      .trim();

  const files = diff?.files ?? [];
  for (const file of files) {
    if (file.status === "binary" || file.hunks.length === 0) {
      continue;
    }
    out.push(`> diff --git a/${file.display_path} b/${file.display_path}`);

    for (const hunk of file.hunks) {
      const lineDrafts = new Map<number, string[]>();
      const commentedIndices: number[] = [];

      for (let idx = 0; idx < hunk.lines.length; idx += 1) {
        const line = hunk.lines[idx]!;
        const matches: string[] = [];
        for (const draft of marginDrafts) {
          if (lineMatchesDraftEnd(file, line, draft)) {
            const clean = cleanDraftText(draft);
            if (clean) {
              matches.push(clean);
            }
          }
        }
        if (matches.length > 0) {
          lineDrafts.set(idx, matches);
          commentedIndices.push(idx);
        }
      }

      let skipping = false;
      for (let idx = 0; idx < hunk.lines.length; idx += 1) {
        const line = hunk.lines[idx]!;
        const keep =
          !trimContext ||
          (commentedIndices.length === 0
            ? idx <= 6
            : commentedIndices.some((cIdx) => Math.abs(idx - cIdx) <= 2));
        if (!keep) {
          if (!skipping) {
            out.push(">");
            out.push("[...]");
            out.push(">");
            skipping = true;
          }
          continue;
        }
        skipping = false;
        const sign =
          line.kind === "addition" ? "+" : line.kind === "deletion" ? "-" : " ";
        out.push(`> ${sign}${line.content}`);

        const comments = lineDrafts.get(idx);
        if (comments && comments.length > 0) {
          out.push("");
          for (const c of comments) {
            out.push(wrap72(c));
            out.push("");
          }
        }
      }
      if (!skipping && trimContext && commentedIndices.length === 0 && hunk.lines.length > 7) {
        out.push("[...]");
      }
    }
  }

  return out
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

/**
 * Composes separate quote block, handwritten body, and optional closing note
 * into a single 72-column plain-text Mailing List email body.
 */
export function composeMailingListBody(params: {
  quoteBlock: string;
  manualBody: string;
  closingNote: string;
}): string {
  const parts: string[] = [];
  const quote = params.quoteBlock.trim();
  const manual = wrap72(params.manualBody.trim());
  const closing = wrap72(params.closingNote.trim());
  if (quote) {
    parts.push(quote);
  }
  if (manual) {
    parts.push(manual);
  }
  if (closing) {
    parts.push(closing);
  }
  return parts.join("\n\n").trim();
}

/**
 * Convenience wrapper for unit tests and initial body generation.
 */
export function buildMailingListReplyBody(params: {
  diff: ItemDiffResponse | null;
  marginDrafts: ReadonlyArray<MarginCommentDraft>;
  trimContext: boolean;
  targetMessage?: DiscussionMessageDto | null;
  closingNote?: string;
}): string {
  return composeMailingListBody({
    quoteBlock: buildMailingListQuoteBlock({
      diff: params.diff,
      marginDrafts: params.marginDrafts,
      trimContext: params.trimContext,
      targetMessage: params.targetMessage,
    }),
    manualBody: "",
    closingNote: params.closingNote ?? "",
  });
}

const CLOSING_SENTINEL = "\n\n-- \n";

/**
 * Persists optional closing note cleanly in SQLite `body_text` using the
 * standard RFC 3676 signature-separator boundary when non-empty so cold
 * reloads restore the closing note separately from handwritten prose.
 */
export function splitPersistedMlSections(raw: string): {
  manualBody: string;
  closingNote: string;
} {
  const idx = raw.lastIndexOf(CLOSING_SENTINEL);
  if (idx < 0) {
    return { manualBody: raw, closingNote: "" };
  }
  return {
    manualBody: raw.slice(0, idx),
    closingNote: raw.slice(idx + CLOSING_SENTINEL.length),
  };
}

/**
 * Incrementally synchronizes PR inline review comments with `marginDrafts`.
 *
 * SQLite is the authoritative source of truth:
 * - Persisted comments (including `manual-*` / `ai-*`) are NEVER deleted just
 *   because a browser has empty `localStorage` (`marginDrafts`).
 * - Comments explicitly deleted/returned locally in DiffTab (present in
 *   `localDeletedIds` tombstones) ARE removed.
 * - Comments marked `user_edited: true` (or in `editedIds`) are NEVER
 *   overwritten by `marginDrafts`.
 * - IDs in `removedIds` (persisted in `dismissed_inline_ids`) never resurrect.
 * - Pre-existing margin drafts suppressed by an explicit `清空草稿` DELETE
 *   (matching `suppressedFingerprints`) are not re-added until edited/recreated.
 */
export function syncPrInlineComments(params: {
  current: ReadonlyArray<DraftInlineCommentDto>;
  marginDrafts: ReadonlyArray<MarginCommentDraft>;
  removedIds: ReadonlySet<string>;
  editedIds: ReadonlySet<string>;
  localDeletedIds?: ReadonlySet<string>;
  suppressedFingerprints?: ReadonlyMap<string, string>;
}): DraftInlineCommentDto[] {
  const {
    current,
    marginDrafts,
    removedIds,
    editedIds,
    localDeletedIds,
    suppressedFingerprints,
  } = params;
  const marginById = new Map(marginDrafts.map((d) => [d.id, d]));
  const result: DraftInlineCommentDto[] = [];
  const seenIds = new Set<string>();

  for (const existing of current) {
    const cid = existing.id;
    if (!cid) {
      result.push(existing);
      continue;
    }
    if (removedIds.has(cid)) {
      continue;
    }
    const matchingMargin = marginById.get(cid);
    if (localDeletedIds?.has(cid) && !matchingMargin) {
      continue;
    }
    seenIds.add(cid);
    if (
      !matchingMargin ||
      existing.user_edited === true ||
      editedIds.has(cid)
    ) {
      result.push(existing);
      continue;
    }
    result.push({
      ...marginDraftToInlineComment(matchingMargin, existing.thread_id),
      code_context:
        matchingMargin.anchorLineContent ??
        extractEvidenceSnippet(matchingMargin.sourceEvidence) ??
        existing.code_context,
      user_edited: existing.user_edited,
    });
  }

  for (const draft of marginDrafts) {
    if (seenIds.has(draft.id) || removedIds.has(draft.id)) {
      continue;
    }
    const suppressedFp = suppressedFingerprints?.get(draft.id);
    if (
      suppressedFp !== undefined &&
      suppressedFp === marginDraftFingerprint(draft)
    ) {
      continue;
    }
    result.push(marginDraftToInlineComment(draft));
  }

  return result;
}

export interface PrTargetedReplyResult {
  comments: DraftInlineCommentDto[];
  editedId: string;
  unremovedId: string | null;
}

/**
 * Applies a targeted PR `@mention` reply strictly matching `threadId` when
 * present (never cross-matching a different thread or manual comment that
 * shares the same line), and reports the ACTUAL matched entry ID so callers
 * mark the real ID as `user_edited`.
 */
export function applyPrTargetedReply(
  current: ReadonlyArray<DraftInlineCommentDto>,
  target: {
    authorLogin: string;
    threadId?: string;
    filePath: string;
    side: "old" | "new";
    startLine: number;
    endLine?: number;
  },
): PrTargetedReplyResult {
  const mention = `@${target.authorLogin}`;
  const diffSide: "LEFT" | "RIGHT" = target.side === "old" ? "LEFT" : "RIGHT";
  const fallbackId = target.threadId
    ? `thread:${target.threadId}`
    : `anchor:${target.filePath}:${diffSide}:${target.startLine}`;

  const matchIdx = current.findIndex((c) => {
    if (target.threadId) {
      return c.thread_id === target.threadId;
    }
    return (
      !c.thread_id &&
      c.file_path === target.filePath &&
      c.diff_side === diffSide &&
      c.start_line === target.startLine
    );
  });

  if (matchIdx >= 0) {
    const existing = current[matchIdx]!;
    const actualId = existing.id ?? fallbackId;
    const nextBody = existing.body.includes(mention)
      ? existing.body
      : `${mention} ${existing.body}`;
    const updated: DraftInlineCommentDto = {
      ...existing,
      id: actualId,
      thread_id: existing.thread_id ?? target.threadId,
      body: nextBody,
      user_edited: true,
    };
    return {
      comments: current.map((c, idx) => (idx === matchIdx ? updated : c)),
      editedId: actualId,
      unremovedId: actualId,
    };
  }

  return {
    comments: [
      ...current,
      {
        id: fallbackId,
        file_path: target.filePath,
        diff_side: diffSide,
        start_line: target.startLine,
        end_line:
          target.endLine !== undefined && target.endLine > target.startLine
            ? target.endLine
            : undefined,
        body: `${mention} `,
        origin: "manual",
        thread_id: target.threadId,
        user_edited: true,
      },
    ],
    editedId: fallbackId,
    unremovedId: fallbackId,
  };
}

/**
 * Extracts exact line content(s) for a diff range so manual and adopted AI
 * inline drafts record anchor context for PR head migration checks.
 */
export function extractDiffLineContent(
  diff: ItemDiffResponse | null,
  filePath: string,
  side: "old" | "new",
  startLine: number,
  endLine: number,
  patchIndex?: number,
  messageId?: string,
): string | undefined {
  if (!diff) {
    return undefined;
  }
  const norm = normalizeRepoPath(filePath);
  const file =
    diff.files.find(
      (f) =>
        normalizeRepoPath(f.display_path) === norm &&
        ((messageId !== undefined && f.message_id === messageId) ||
          (patchIndex !== undefined && f.patch_index === patchIndex)),
    ) ??
    diff.files.find((f) =>
      [f.display_path, f.new_path, f.old_path].some(
        (p) => p !== undefined && normalizeRepoPath(p) === norm,
      ),
    );
  if (!file) {
    return undefined;
  }
  const byLine = new Map<number, string>();
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      const ln = lineNumberForSide(line, side);
      if (ln !== undefined && ln >= startLine && ln <= endLine && !byLine.has(ln)) {
        byLine.set(ln, line.content);
      }
    }
  }
  if (byLine.size === 0) {
    return undefined;
  }
  const lines: string[] = [];
  for (let ln = startLine; ln <= endLine; ln += 1) {
    const content = byLine.get(ln);
    if (content === undefined) {
      return undefined;
    }
    lines.push(content);
  }
  return lines.join("\n");
}

export type PrInlineDraftMutation =
  | { kind: "upsert"; draft: MarginCommentDraft }
  | { kind: "delete"; draftId: string };

export type MergePrInlineDraftMutationResult =
  | { skippedReason: "stale_revision" }
  | { skippedReason?: undefined; payload: SaveReplyDraftRequest };

/**
 * Merges a single Changes (`DiffTab`) inline draft mutation into the latest
 * persisted PR reply draft without clobbering `body_text`, `review_decision`,
 * or comments authored on another client. Refuses to overwrite stale-head
 * drafts silently.
 */
export function mergePrInlineDraftMutation(params: {
  existing: ReplyDraftDto | null | undefined;
  revision: string;
  mutation: PrInlineDraftMutation;
}): MergePrInlineDraftMutationResult {
  const { existing, revision, mutation } = params;
  if (
    existing?.target_revision &&
    existing.target_revision.length > 0 &&
    existing.target_revision !== revision
  ) {
    return { skippedReason: "stale_revision" };
  }

  const existingComments = existing?.inline_comments ?? [];
  const dismissedSet = new Set(existing?.dismissed_inline_ids ?? []);
  let nextComments: DraftInlineCommentDto[];

  if (mutation.kind === "upsert") {
    const target = mutation.draft;
    const matchIdx = existingComments.findIndex((c) => c.id === target.id);
    if (matchIdx >= 0) {
      const prev = existingComments[matchIdx]!;
      const updated = marginDraftToInlineComment(target, prev.thread_id);
      nextComments = existingComments.map((c, idx) =>
        idx === matchIdx
          ? {
              ...updated,
              code_context: updated.code_context ?? prev.code_context,
              user_edited: prev.user_edited,
            }
          : c,
      );
    } else {
      nextComments = [...existingComments, marginDraftToInlineComment(target)];
    }
    dismissedSet.delete(target.id);
  } else {
    nextComments = existingComments.filter((c) => c.id !== mutation.draftId);
    if (mutation.draftId.trim().length > 0) {
      dismissedSet.add(mutation.draftId);
    }
  }

  return {
    payload: {
      target_revision: existing?.target_revision ?? revision,
      to: [],
      cc: [],
      review_decision: existing?.review_decision ?? "comment",
      body_text: existing?.body_text ?? "",
      inline_comments: nextComments,
      dismissed_inline_ids: Array.from(dismissedSet).sort(),
      trim_context: false,
      trailers: [],
    },
  };
}

/**
 * Builds a Mailing List-compatible `PUT /draft` payload from the current Changes
 * margin drafts. Preserves the single 72-column plain-text reply contract
 * (`inline_comments: []`, `dismissed_inline_ids: []`) while keeping existing
 * headers, handwritten body, closing note, and trailers intact.
 */
export function buildMailingListInlineDraftSavePayload(params: {
  existing: ReplyDraftDto | null | undefined;
  diff: ItemDiffResponse | null;
  revision: string;
  marginDrafts: ReadonlyArray<MarginCommentDraft>;
}): MergePrInlineDraftMutationResult {
  const { existing, diff, revision, marginDrafts } = params;
  if (
    existing?.target_revision &&
    existing.target_revision.length > 0 &&
    existing.target_revision !== revision
  ) {
    return { skippedReason: "stale_revision" };
  }

  const trimContext = existing?.trim_context ?? false;
  const quoteBlock = buildMailingListQuoteBlock({
    diff,
    marginDrafts,
    trimContext,
  });
  const manualBody = existing?.manual_body ?? "";
  const closingNote = existing?.closing_note ?? "";
  const bodyText = composeMailingListBody({
    quoteBlock,
    manualBody,
    closingNote,
  });

  return {
    payload: {
      target_revision: existing?.target_revision ?? revision,
      target_message_id: existing?.target_message_id,
      reply_to_addr: existing?.reply_to_addr,
      subject: existing?.subject,
      to: existing?.to ?? [],
      cc: existing?.cc ?? [],
      body_text: bodyText,
      quote_block: quoteBlock,
      manual_body: existing?.manual_body,
      closing_note: existing?.closing_note,
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: trimContext,
      trailers: existing?.trailers ?? [],
    },
  };
}

export type PrCommentMigrationReason =
  | "unchanged"
  | "remapped"
  | "diff_unavailable"
  | "file_missing"
  | "line_missing"
  | "content_changed"
  | "ambiguous_match"
  | "no_anchor_context";

export interface PrCommentLocationNotice {
  reason: Exclude<PrCommentMigrationReason, "unchanged">;
  originalFilePath: string;
  originalStartLine: number;
  originalEndLine?: number;
  message: string;
}

export interface MigratePrInlineCommentsResult {
  comments: DraftInlineCommentDto[];
  uncertainById: Record<string, PrCommentLocationNotice>;
  relocatedById: Record<string, PrCommentLocationNotice>;
}

interface NumberedDiffLine {
  lineNumber: number;
  content: string;
}

function formatLineRangeText(
  filePath: string,
  startLine: number,
  endLine?: number,
): string {
  return endLine !== undefined && endLine > startLine
    ? `${filePath}:${startLine}-${endLine}`
    : `${filePath}:${startLine}`;
}

function findMatchingDiffFile(
  diff: ItemDiffResponse,
  filePath: string,
): DiffFileDto | undefined {
  const norm = normalizeRepoPath(filePath);
  const direct = diff.files.find((f) => {
    const newPath = f.new_path ? normalizeRepoPath(f.new_path) : undefined;
    const displayPath = normalizeRepoPath(f.display_path);
    return newPath === norm || displayPath === norm;
  });
  if (direct) {
    return direct;
  }
  return diff.files.find(
    (f) => f.old_path !== undefined && normalizeRepoPath(f.old_path) === norm,
  );
}

function collectOrderedLinesForSide(
  file: DiffFileDto,
  side: "old" | "new",
): NumberedDiffLine[] {
  const byLine = new Map<number, string>();
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      const ln = lineNumberForSide(line, side);
      if (ln !== undefined && !byLine.has(ln)) {
        byLine.set(ln, line.content);
      }
    }
  }
  return Array.from(byLine.entries())
    .sort((a, b) => a[0] - b[0])
    .map(([lineNumber, content]) => ({ lineNumber, content }));
}

function findContiguousLineMatches(
  lines: ReadonlyArray<NumberedDiffLine>,
  expectedLines: ReadonlyArray<string>,
  trimCompare: boolean,
): NumberedDiffLine[][] {
  const span = expectedLines.length;
  if (span === 0 || lines.length < span) {
    return [];
  }
  const matches: NumberedDiffLine[][] = [];
  for (let i = 0; i <= lines.length - span; i += 1) {
    let ok = true;
    const startNo = lines[i]!.lineNumber;
    for (let k = 0; k < span; k += 1) {
      const candidate = lines[i + k]!;
      const expected = expectedLines[k]!;
      if (candidate.lineNumber !== startNo + k) {
        ok = false;
        break;
      }
      const same = trimCompare
        ? candidate.content.trim() === expected.trim()
        : candidate.content === expected;
      if (!same) {
        ok = false;
        break;
      }
    }
    if (ok) {
      matches.push(lines.slice(i, i + span));
    }
  }
  return matches;
}

function linesMatchContext(
  actualLines: ReadonlyArray<string>,
  expectedLines: ReadonlyArray<string>,
): boolean {
  if (actualLines.length !== expectedLines.length) {
    return false;
  }
  const exact = actualLines.every((line, idx) => line === expectedLines[idx]);
  if (exact) {
    return true;
  }
  const allNonEmpty = expectedLines.every((line) => line.trim().length > 0);
  return (
    allNonEmpty &&
    actualLines.every((line, idx) => line.trim() === expectedLines[idx]!.trim())
  );
}

/**
 * Revalidates PR inline review comments when migrating a draft to a new
 * `head_sha`.
 *
 * - Preserves comment text unconditionally.
 * - Remaps uniquely matched shifted code anchors to the new line (and renamed
 *   file path when applicable) and reports them in `relocatedById`.
 * - Flags removed files, missing lines, changed content, ambiguous duplicate
 *   matches, or comments lacking anchor context in `uncertainById` so the UI
 *   blocks blind submission until the reviewer checks or removes them.
 */
export function migratePrInlineComments(params: {
  comments: ReadonlyArray<DraftInlineCommentDto>;
  newDiff: ItemDiffResponse | null;
  oldDiff?: ItemDiffResponse | null;
  oldRevision?: string;
  localMarginDrafts?: ReadonlyArray<MarginCommentDraft>;
}): MigratePrInlineCommentsResult {
  const { comments, newDiff, oldDiff, oldRevision, localMarginDrafts } = params;
  const localById = new Map((localMarginDrafts ?? []).map((d) => [d.id, d]));
  const usableOldDiff =
    oldDiff && (!oldRevision || oldDiff.revision === oldRevision)
      ? oldDiff
      : null;

  const migrated: DraftInlineCommentDto[] = [];
  const uncertainById: Record<string, PrCommentLocationNotice> = {};
  const relocatedById: Record<string, PrCommentLocationNotice> = {};

  for (let idx = 0; idx < comments.length; idx += 1) {
    const comment = comments[idx]!;
    const cid = comment.id ?? `saved-pr-${idx}`;
    const startLine = comment.start_line;
    const endLine =
      comment.end_line !== undefined && comment.end_line >= startLine
        ? comment.end_line
        : startLine;
    const side: "old" | "new" = comment.diff_side === "LEFT" ? "old" : "new";
    const localDraft = comment.id ? localById.get(comment.id) : undefined;
    const expectedContext =
      comment.code_context ??
      localDraft?.anchorLineContent ??
      extractEvidenceSnippet(localDraft?.sourceEvidence) ??
      extractDiffLineContent(
        usableOldDiff,
        comment.file_path,
        side,
        startLine,
        endLine,
        comment.patch_index,
        comment.message_id,
      );

    const baseNotice = {
      originalFilePath: comment.file_path,
      originalStartLine: startLine,
      originalEndLine: endLine > startLine ? endLine : undefined,
    };

    if (!newDiff) {
      migrated.push({ ...comment, id: cid, code_context: expectedContext });
      uncertainById[cid] = {
        ...baseNotice,
        reason: "diff_unavailable",
        message: "无法读取新版本 Diff，请人工确认评论位置后再提交。",
      };
      continue;
    }

    const newFile = findMatchingDiffFile(newDiff, comment.file_path);
    if (
      !newFile ||
      newFile.status === "deleted" ||
      newFile.status === "binary" ||
      newFile.hunks.length === 0
    ) {
      migrated.push({ ...comment, id: cid, code_context: expectedContext });
      uncertainById[cid] = {
        ...baseNotice,
        reason: "file_missing",
        message: `目标文件 ${comment.file_path} 在新版本 Diff 中已移除或不可用，请核对或删除。`,
      };
      continue;
    }

    const orderedLines = collectOrderedLinesForSide(newFile, side);
    const byLineNo = new Map(orderedLines.map((l) => [l.lineNumber, l.content]));
    const actualAtRange: string[] = [];
    let rangePresent = true;
    for (let ln = startLine; ln <= endLine; ln += 1) {
      const content = byLineNo.get(ln);
      if (content === undefined) {
        rangePresent = false;
        break;
      }
      actualAtRange.push(content);
    }

    const expectedLines =
      expectedContext !== undefined
        ? expectedContext.replace(/\r\n/g, "\n").split("\n")
        : null;

    if (rangePresent && expectedLines) {
      if (linesMatchContext(actualAtRange, expectedLines)) {
        const renamed =
          normalizeRepoPath(newFile.display_path) !==
          normalizeRepoPath(comment.file_path);
        const updatedComment: DraftInlineCommentDto = {
          ...comment,
          id: cid,
          file_path: newFile.display_path,
          code_context: actualAtRange.join("\n"),
        };
        migrated.push(updatedComment);
        if (renamed) {
          relocatedById[cid] = {
            ...baseNotice,
            reason: "remapped",
            message: `文件已重命名：原 ${comment.file_path} → 新 ${newFile.display_path}`,
          };
        }
        continue;
      }
    }

    if (expectedLines) {
      let matches = findContiguousLineMatches(orderedLines, expectedLines, false);
      if (
        matches.length === 0 &&
        expectedLines.every((line) => line.trim().length > 0)
      ) {
        matches = findContiguousLineMatches(orderedLines, expectedLines, true);
      }

      if (matches.length === 1) {
        const match = matches[0]!;
        const newStart = match[0]!.lineNumber;
        const newEnd = match[match.length - 1]!.lineNumber;
        const oldLoc = formatLineRangeText(
          comment.file_path,
          startLine,
          baseNotice.originalEndLine,
        );
        const newLoc = formatLineRangeText(
          newFile.display_path,
          newStart,
          newEnd > newStart ? newEnd : undefined,
        );
        migrated.push({
          ...comment,
          id: cid,
          file_path: newFile.display_path,
          start_line: newStart,
          end_line: newEnd > newStart ? newEnd : undefined,
          code_context: match.map((l) => l.content).join("\n"),
        });
        relocatedById[cid] = {
          ...baseNotice,
          reason: "remapped",
          message: `代码已移动，已重映射：原 ${oldLoc} → 新 ${newLoc}`,
        };
        continue;
      }

      if (matches.length > 1) {
        migrated.push({ ...comment, id: cid, code_context: expectedContext });
        uncertainById[cid] = {
          ...baseNotice,
          reason: "ambiguous_match",
          message: `在新版本 ${newFile.display_path} 中找到 ${matches.length} 处相同代码，无法唯一确定位置，请人工核对。`,
        };
        continue;
      }

      migrated.push({ ...comment, id: cid, code_context: expectedContext });
      uncertainById[cid] = {
        ...baseNotice,
        reason: rangePresent ? "content_changed" : "line_missing",
        message: rangePresent
          ? "原行代码在新版本中已变更且未找到唯一匹配，请核对位置后再提交。"
          : "原行号已不在新版本 Diff 中且未找到匹配代码，请核对或删除。",
      };
      continue;
    }

    // No anchor code context available to confirm line content stayed identical.
    migrated.push({ ...comment, id: cid });
    uncertainById[cid] = {
      ...baseNotice,
      reason: rangePresent ? "no_anchor_context" : "line_missing",
      message: rangePresent
        ? "缺少原行代码快照，无法自动确认内容是否变化，请人工确认位置。"
        : "原行号已不在新版本 Diff 中，且缺少代码快照，请核对或删除。",
    };
  }

  return { comments: migrated, uncertainById, relocatedById };
}
