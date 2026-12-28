import type {
  DiffFileDto,
  DiffLineDto,
  DiscussionMessageDto,
  DraftInlineCommentDto,
  ItemDiffResponse,
} from "../generated";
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
      const trimmed = line.trim();
      if (
        trimmed.length <= WRAP_COLS ||
        trimmed.startsWith(">") ||
        trimmed === "[...]" ||
        /^https?:\/\/\S+$/i.test(trimmed) ||
        /^[A-Za-z][A-Za-z0-9-]*:\s+\S/.test(trimmed)
      ) {
        return line;
      }
      const words = trimmed.split(/\s+/);
      const out: string[] = [];
      let current = "";
      for (const word of words) {
        if (!current) {
          current = word;
        } else if (current.length + 1 + word.length <= WRAP_COLS) {
          current = `${current} ${word}`;
        } else {
          out.push(current);
          current = word;
        }
      }
      if (current) {
        out.push(current);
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

export function marginDraftToInlineComment(
  d: MarginCommentDraft,
  threadId?: string,
): DraftInlineCommentDto {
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
  };
}

export function marginDraftsToInlineComments(
  drafts: ReadonlyArray<MarginCommentDraft>,
): DraftInlineCommentDto[] {
  return drafts.map((d) => marginDraftToInlineComment(d));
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
