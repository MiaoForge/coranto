import { tr } from "../i18n";
import type {
  AgentReviewCommentDto,
  DiffFileDto,
  DiscussionMessageDto,
  ItemDiffResponse,
  ItemDiscussionResponse,
} from "../generated";
import type { CodeAnchor } from "../store/uiStore";
import type { FlattenedDiffResult } from "./diffLayout";
import { normalizeDiffSide, normalizeRepoPath, resolveDiffAnchor } from "./discussion";

export type MarginSeverity = "high" | "note";

/**
 * Canonical anchor identity shared across manual comments, merged margin cards,
 * AI suggestions, and targeted replies (matching M1.5b's `CodeAnchor`).
 */
export interface MarginAnchorIdentity {
  itemId: string;
  revision: string;
  filePath: string;
  side: "old" | "new";
  startLine: number;
  endLine: number;
  patchIndex?: number;
  messageId?: string;
}

export interface AiSuggestionFixture {
  id: string;
  itemId: string;
  revision: string;
  filePath: string;
  side: "old" | "new";
  startLine: number;
  endLine: number;
  patchIndex?: number;
  messageId?: string;
  severity: MarginSeverity;
  sourceLabel: string;
  title: string;
  evidence: string;
  impact?: string;
  detail: string;
  /** Author-facing prose, separate from the internal finding title. */
  draftText?: string;
}

export interface MarginCommentDraft {
  id: string;
  itemId: string;
  revision: string;
  filePath: string;
  side: "old" | "new";
  startLine: number;
  endLine: number;
  patchIndex?: number;
  messageId?: string;
  body: string;
  origin: "manual" | "ai";
  sourceSuggestionId?: string;
  sourceLabel?: string;
  sourceTitle?: string;
  sourceEvidence?: string;
  /** Exact diff line content(s) captured when the draft was created so PR head
   * migration can distinguish unchanged anchors, line shifts, and edits. */
  anchorLineContent?: string;
  severity?: MarginSeverity;
  updatedAt: number;
}

export interface MarginThreadAnchor {
  filePath: string;
  side: "old" | "new";
  startLine: number;
  endLine?: number;
}

export interface MarginThreadNode {
  id: string;
  message: DiscussionMessageDto;
  depth: number;
  parentId?: string;
  parentAuthor?: string;
  anchorOverride?: MarginThreadAnchor;
}

export interface MarginCardModel {
  id: string;
  lineKey: string;
  anchor: MarginAnchorIdentity;
  threadNodes: MarginThreadNode[];
  suggestions: AiSuggestionFixture[];
  highestSeverity: MarginSeverity;
  rowIndex: number;
}

export interface MarginLayoutInputCard {
  id: string;
  anchorY: number;
  cardHeight: number;
  severity: MarginSeverity;
  rowOrder: number;
}

export interface MarginLayoutOptions {
  gap?: number;
  anchorOffset?: number;
  connectorOffset?: number;
  minTop?: number;
}

export interface MarginLayoutCardPlacement {
  id: string;
  anchorY: number;
  cardTop: number;
  cardHeight: number;
  connectorStartY: number;
  connectorEndY: number;
  severity: MarginSeverity;
}

export interface MarginConnectorPath {
  id: string;
  d: string;
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  severity: MarginSeverity;
}

export function marginScopeKey(itemId: string, revision: string): string {
  return `${itemId}:${revision}`;
}

export function formatMarginRangeLabel(
  filePath: string,
  startLine: number,
  endLine: number,
): string {
  return endLine > startLine
    ? `${filePath}:${startLine}-${endLine}`
    : `${filePath}:${startLine}`;
}

/**
 * Pure non-overlapping margin card layout algorithm.
 *
 * Cards are sorted strictly by anchor line Y coordinate (then row order and id)
 * and stacked monotonically with at least `gap` pixels between adjacent cards.
 * Both `connectorStartY` and `connectorEndY` are monotonically non-decreasing
 * (and strictly increasing for distinct cards), guaranteeing zero Bézier curve
 * crossings under `buildBezierConnectorPaths`.
 */
export function computeNonCrossingMarginLayout(
  cards: ReadonlyArray<MarginLayoutInputCard>,
  options: MarginLayoutOptions = {},
): MarginLayoutCardPlacement[] {
  const gap = options.gap ?? 12;
  const anchorOffset = options.anchorOffset ?? 26;
  const connectorOffset = options.connectorOffset ?? 22;
  let minNextTop = options.minTop ?? 0;
  let prevStartY = -Infinity;
  let prevEndY = -Infinity;

  const sorted = [...cards].sort((a, b) => {
    if (a.anchorY !== b.anchorY) {
      return a.anchorY - b.anchorY;
    }
    if (a.rowOrder !== b.rowOrder) {
      return a.rowOrder - b.rowOrder;
    }
    return a.id.localeCompare(b.id);
  });

  const placements: MarginLayoutCardPlacement[] = [];
  for (const card of sorted) {
    const height = Math.max(24, card.cardHeight);
    const desiredTop = Math.max(0, card.anchorY - anchorOffset);
    const cardTop = Math.max(minNextTop, desiredTop);
    minNextTop = cardTop + height + gap;

    const rawStartY = card.anchorY;
    const connectorStartY =
      rawStartY <= prevStartY ? prevStartY + 1 : rawStartY;
    const rawEndY = cardTop + Math.min(connectorOffset, height * 0.5);
    const connectorEndY = rawEndY <= prevEndY ? prevEndY + 1 : rawEndY;

    prevStartY = connectorStartY;
    prevEndY = connectorEndY;

    placements.push({
      id: card.id,
      anchorY: card.anchorY,
      cardTop,
      cardHeight: height,
      connectorStartY,
      connectorEndY,
      severity: card.severity,
    });
  }

  return placements;
}

/**
 * Generates smooth horizontal cubic Bézier connector paths from diff code rows
 * (`x1`) to right-margin floating cards (`x2`). Because `x(t)` uses the same
 * monotonic control ratio for every curve and `y1`/`y2` preserve card order,
 * curves can never intersect on `t ∈ [0, 1]`.
 */
export function buildBezierConnectorPaths(
  placements: ReadonlyArray<MarginLayoutCardPlacement>,
  x1: number,
  x2: number,
  curveRatio = 0.52,
): MarginConnectorPath[] {
  const dx = (x2 - x1) * curveRatio;
  return placements.map((p) => {
    const y1 = p.connectorStartY;
    const y2 = p.connectorEndY;
    const d = `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
    return {
      id: p.id,
      d,
      x1,
      y1,
      x2,
      y2,
      severity: p.severity,
    };
  });
}

function firstEditableLine(
  file: DiffFileDto,
): { side: "old" | "new"; lineNumber: number; content: string; kind: "addition" | "deletion" | "context" } | null {
  // Prefer additions (`new` side) so AI suggestions merge naturally with
  // RIGHT-side PR threads and Mailing List `file_refs` when both exist on the
  // same line number; fall back to deletions only for deletion-only hunks.
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      if (line.kind === "addition" && line.new_line !== undefined) {
        return { side: "new", lineNumber: line.new_line, content: line.content, kind: "addition" };
      }
    }
  }
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      if (line.kind === "deletion" && line.old_line !== undefined) {
        return { side: "old", lineNumber: line.old_line, content: line.content, kind: "deletion" };
      }
    }
  }
  const firstHunk = file.hunks[0];
  const firstLine = firstHunk?.lines[0];
  if (!firstLine) {
    return null;
  }
  if (firstLine.new_line !== undefined) {
    return { side: "new", lineNumber: firstLine.new_line, content: firstLine.content, kind: "context" };
  }
  if (firstLine.old_line !== undefined) {
    return { side: "old", lineNumber: firstLine.old_line, content: firstLine.content, kind: "context" };
  }
  return null;
}

/**
 * Converts a real persisted `AgentReviewCommentDto` returned by `corantod`
 * into the right-margin card suggestion model shared by `AgentBar` and `DiffTab`.
 */
export function agentCommentToMarginSuggestion(
  comment: AgentReviewCommentDto,
): AiSuggestionFixture {
  return {
    id: comment.suggestion_id,
    itemId: comment.item_id,
    revision: comment.revision,
    filePath: comment.file_path,
    side: comment.side,
    startLine: comment.line_start,
    endLine: comment.line_end,
    severity: comment.severity === "high" ? "high" : "note",
    sourceLabel: comment.provider,
    title: comment.title,
    evidence: comment.evidence_snippet,
    impact: comment.body,
    detail: comment.suggested_comment || comment.body,
    draftText: comment.suggested_comment || comment.body,
  };
}

/**
 * Deterministic local AI suggestion generator intended strictly for unit tests
 * and explicit demo harnesses. Production views must only render real review
 * findings returned by `corantod` (never inject these fixtures automatically).
 */
export function buildDeterministicAiSuggestions(
  diff: ItemDiffResponse | null,
): AiSuggestionFixture[] {
  if (!diff || diff.files.length === 0) {
    return [];
  }

  const out: AiSuggestionFixture[] = [];
  for (let fIdx = 0; fIdx < diff.files.length && out.length < 2; fIdx += 1) {
    const file = diff.files[fIdx];
    if (!file || file.status === "binary" || file.hunks.length === 0) {
      continue;
    }
    const target = firstEditableLine(file);
    if (!target) {
      continue;
    }
    const isFirst = out.length === 0;
    const excerpt = target.content.trim().slice(0, 64) || `line ${target.lineNumber}`;
    out.push({
      id: `ai:${diff.item_id}:${diff.revision}:${file.display_path}:${target.side}:${target.lineNumber}:${file.patch_index ?? fIdx}`,
      itemId: diff.item_id,
      revision: diff.revision,
      filePath: file.display_path,
      side: target.side,
      startLine: target.lineNumber,
      endLine: target.lineNumber,
      patchIndex: file.patch_index,
      messageId: file.message_id,
      severity: isFirst ? "high" : "note",
      sourceLabel: isFirst ? "AI Shadow Review · Fixture" : tr("AI 边界建议 · Fixture"),
      title: isFirst
        ? tr("建议核验边界与空值处理路径")
        : tr("建议确认该变更与周边文档/测试保持一致"),
      evidence: `${file.display_path}:${target.lineNumber}  ${excerpt}`,
      detail: isFirst
        ? tr("（M1 本地确定性示例数据）请确认该分支在边界输入、错误返回及并发调用下的安全性。")
        : tr("（M1 本地确定性示例数据）该行处于本次改动入口，建议补充简短回归覆盖或说明。"),
    });
  }

  return out;
}

interface RawAnchorCluster {
  lineKey: string;
  anchor: MarginAnchorIdentity;
  messages: DiscussionMessageDto[];
  nodeAnchorByMsgId: Map<string, MarginThreadAnchor>;
  suggestions: AiSuggestionFixture[];
}

function lineSideFromKey(
  diff: ItemDiffResponse,
  lineKey: string,
  fallback: "old" | "new",
): "old" | "new" {
  const parts = lineKey.split(":");
  if (parts.length !== 3) {
    return fallback;
  }
  const fIdx = Number.parseInt(parts[0] ?? "", 10);
  const hIdx = Number.parseInt(parts[1] ?? "", 10);
  const lIdx = Number.parseInt(parts[2] ?? "", 10);
  const line = diff.files[fIdx]?.hunks[hIdx]?.lines[lIdx];
  if (!line) {
    return fallback;
  }
  if (line.kind === "deletion") {
    return "old";
  }
  return "new";
}

function resolveAnchorToLineKey(
  diff: ItemDiffResponse,
  anchor: CodeAnchor,
): { lineKey: string; file: DiffFileDto; side: "old" | "new" } | null {
  // Resolve strictly against the full `diff` (never filtered by collapsed/visible
  // DOM rows) so file collapse/Viewed toggles can never change reply identity or
  // degrade a multi-ref parent into a single-ref parent.
  const res = resolveDiffAnchor(diff, anchor);
  if (res.status !== "matched") {
    return null;
  }
  const side = anchor.side ?? lineSideFromKey(diff, res.primaryLineKey, "new");
  return { lineKey: res.primaryLineKey, file: res.file, side };
}

function parseLineKeyHunk(lineKey: string): string | null {
  const parts = lineKey.split(":");
  if (parts.length !== 3) {
    return null;
  }
  return `${parts[0]}:${parts[1]}`;
}

function canInheritAcrossMessages(
  child: DiscussionMessageDto,
  parent: DiscussionMessageDto,
): boolean {
  if (child.revision && parent.revision && child.revision !== parent.revision) {
    return false;
  }
  if (
    child.patch_index !== undefined &&
    parent.patch_index !== undefined &&
    child.patch_index !== parent.patch_index
  ) {
    return false;
  }
  return true;
}

function buildClusterThreadNodes(
  messages: ReadonlyArray<DiscussionMessageDto>,
  allMessagesById: ReadonlyMap<string, DiscussionMessageDto>,
  nodeAnchorByMsgId: ReadonlyMap<string, MarginThreadAnchor>,
): MarginThreadNode[] {
  const clusterIds = new Set(messages.map((m) => m.id));
  const deduped: DiscussionMessageDto[] = [];
  const seen = new Set<string>();
  for (const msg of messages) {
    if (!seen.has(msg.id)) {
      seen.add(msg.id);
      deduped.push(msg);
    }
  }

  const byId = new Map(deduped.map((m) => [m.id, m]));
  const childrenByParent = new Map<string, DiscussionMessageDto[]>();
  const roots: DiscussionMessageDto[] = [];

  for (const msg of deduped) {
    const parentInCluster =
      msg.parent_id && byId.has(msg.parent_id) && msg.parent_id !== msg.id
        ? msg.parent_id
        : undefined;
    if (parentInCluster) {
      const list = childrenByParent.get(parentInCluster) ?? [];
      list.push(msg);
      childrenByParent.set(parentInCluster, list);
    } else {
      roots.push(msg);
    }
  }

  const sortMsgs = (a: DiscussionMessageDto, b: DiscussionMessageDto) => {
    if (a.sent_at !== b.sent_at) {
      return a.sent_at - b.sent_at;
    }
    return a.id.localeCompare(b.id);
  };
  roots.sort(sortMsgs);
  for (const list of childrenByParent.values()) {
    list.sort(sortMsgs);
  }

  // Iterative cycle-safe DFS so malformed cyclic reply chains never loop
  // and pure cycles (where no node lacks an in-cluster parent) are still emitted.
  const out: MarginThreadNode[] = [];
  const visited = new Set<string>();
  const runFromRoot = (rootMsg: DiscussionMessageDto) => {
    const stack: Array<{ msg: DiscussionMessageDto; depth: number; parentId?: string }> = [
      { msg: rootMsg, depth: 0 },
    ];
    while (stack.length > 0) {
      const current = stack.pop()!;
      if (visited.has(current.msg.id)) {
        continue;
      }
      visited.add(current.msg.id);
      const resolvedParentId =
        current.parentId ??
        (current.msg.parent_id && clusterIds.has(current.msg.parent_id)
          ? current.msg.parent_id
          : undefined);
      const parentMsg = resolvedParentId
        ? byId.get(resolvedParentId) ?? allMessagesById.get(resolvedParentId)
        : undefined;

      out.push({
        id: current.msg.id,
        message: current.msg,
        depth: current.depth,
        parentId: resolvedParentId,
        parentAuthor: parentMsg?.author_name,
        anchorOverride: nodeAnchorByMsgId.get(current.msg.id),
      });

      const children = childrenByParent.get(current.msg.id) ?? [];
      for (let i = children.length - 1; i >= 0; i -= 1) {
        const child = children[i]!;
        if (!visited.has(child.id)) {
          stack.push({
            msg: child,
            depth: current.depth + 1,
            parentId: current.msg.id,
          });
        }
      }
    }
  };

  for (const root of roots) {
    if (!visited.has(root.id)) {
      runFromRoot(root);
    }
  }
  const sortedAll = [...deduped].sort(sortMsgs);
  for (const msg of sortedAll) {
    if (!visited.has(msg.id)) {
      runFromRoot(msg);
    }
  }

  return out;
}

/**
 * Merges community discussion floors (GitHub PR inline threads and Mailing List
 * `file_refs` replies) with unresolved AI Shadow Review fixtures anchored to the
 * same diff line into unified floating right-margin cards ordered by row index.
 */
export function clusterMarginCards(
  diff: ItemDiffResponse | null,
  flattened: FlattenedDiffResult,
  discussion: ItemDiscussionResponse | null,
  aiSuggestions: ReadonlyArray<AiSuggestionFixture>,
  adoptedSuggestionIds: ReadonlySet<string>,
  dismissedSuggestionIds: ReadonlySet<string>,
): MarginCardModel[] {
  if (!diff) {
    return [];
  }

  const clusters = new Map<string, RawAnchorCluster>();
  const ensureCluster = (
    lineKey: string,
    anchor: MarginAnchorIdentity,
  ): RawAnchorCluster => {
    const existing = clusters.get(lineKey);
    if (existing) {
      if (anchor.endLine > existing.anchor.endLine) {
        existing.anchor.endLine = anchor.endLine;
      }
      return existing;
    }
    const created: RawAnchorCluster = {
      lineKey,
      anchor: { ...anchor },
      messages: [],
      nodeAnchorByMsgId: new Map(),
      suggestions: [],
    };
    clusters.set(lineKey, created);
    return created;
  };

  const isMailingList = diff.protocol === "mailing_list";
  const allMessages = discussion?.messages ?? [];
  const allMessagesById = new Map(allMessages.map((m) => [m.id, m]));
  interface ResolvedMsgAnchor {
    lineKey: string;
    anchor: MarginAnchorIdentity;
    ownAnchor: MarginThreadAnchor;
    hunkKey: string | null;
  }
  const threadAnchorByThreadId = new Map<string, ResolvedMsgAnchor>();
  // Track EVERY distinct resolved anchor per message ID across the FULL diff so
  // multi-ref messages never overwrite one card's reply anchor with another's,
  // and collapsing a file never degrades a multi-ref parent to single-ref.
  const distinctAnchorsByMsgId = new Map<string, Map<string, ResolvedMsgAnchor>>();
  const recordMsgAnchor = (msgId: string, entry: ResolvedMsgAnchor) => {
    const byKey = distinctAnchorsByMsgId.get(msgId) ?? new Map<string, ResolvedMsgAnchor>();
    if (!byKey.has(entry.lineKey)) {
      byKey.set(entry.lineKey, entry);
      distinctAnchorsByMsgId.set(msgId, byKey);
    }
  };
  const getUniqueMsgAnchor = (msgId: string): ResolvedMsgAnchor | null => {
    const byKey = distinctAnchorsByMsgId.get(msgId);
    if (!byKey || byKey.size !== 1) {
      return null;
    }
    return byKey.values().next().value ?? null;
  };
  const anchoredEntries: Array<{ msg: DiscussionMessageDto; resolved: ResolvedMsgAnchor }> = [];

  // Pass 1: resolve every message carrying explicit PR anchors, matching PR
  // `thread_id`, or `file_refs` against the complete `diff`.
  for (const msg of allMessages) {
    if (msg.file_path && msg.start_line !== undefined) {
      const explicitSide = normalizeDiffSide(msg.diff_side);
      const endLine = msg.end_line ?? msg.start_line;
      const resolved = resolveAnchorToLineKey(diff, {
        itemId: diff.item_id,
        revision: diff.revision,
        filePath: msg.file_path,
        side: explicitSide,
        startLine: msg.start_line,
        endLine,
        patchIndex: msg.patch_index,
        messageId: msg.message_id,
        threadId: msg.thread_id,
      });
      if (resolved) {
        const anchor: MarginAnchorIdentity = {
          itemId: diff.item_id,
          revision: diff.revision,
          filePath: resolved.file.display_path,
          side: resolved.side,
          startLine: msg.start_line,
          endLine,
          patchIndex: resolved.file.patch_index ?? msg.patch_index,
          messageId: msg.message_id ?? resolved.file.message_id,
        };
        const ownAnchor: MarginThreadAnchor = {
          filePath: anchor.filePath,
          side: anchor.side,
          startLine: anchor.startLine,
          endLine: anchor.endLine,
        };
        const entry: ResolvedMsgAnchor = {
          lineKey: resolved.lineKey,
          anchor,
          ownAnchor,
          hunkKey: parseLineKeyHunk(resolved.lineKey),
        };
        recordMsgAnchor(msg.id, entry);
        anchoredEntries.push({ msg, resolved: entry });
        if (msg.thread_id && !threadAnchorByThreadId.has(msg.thread_id)) {
          threadAnchorByThreadId.set(msg.thread_id, entry);
        }
        continue;
      }
    }

    if (msg.thread_id && threadAnchorByThreadId.has(msg.thread_id)) {
      const inherited = threadAnchorByThreadId.get(msg.thread_id)!;
      recordMsgAnchor(msg.id, inherited);
      anchoredEntries.push({ msg, resolved: inherited });
      continue;
    }

    if (msg.file_refs.length > 0) {
      for (const ref of msg.file_refs) {
        const endLine = ref.end_line ?? ref.start_line;
        const resolved = resolveAnchorToLineKey(diff, {
          itemId: diff.item_id,
          revision: diff.revision,
          filePath: ref.path,
          startLine: ref.start_line,
          endLine,
          patchIndex: msg.patch_index,
          messageId: msg.message_id,
        });
        if (!resolved) {
          continue;
        }
        const anchor: MarginAnchorIdentity = {
          itemId: diff.item_id,
          revision: diff.revision,
          filePath: resolved.file.display_path,
          side: resolved.side,
          startLine: ref.start_line,
          endLine,
          patchIndex: resolved.file.patch_index ?? msg.patch_index,
          messageId: msg.message_id ?? resolved.file.message_id,
        };
        const ownAnchor: MarginThreadAnchor = {
          filePath: anchor.filePath,
          side: anchor.side,
          startLine: anchor.startLine,
          endLine: anchor.endLine,
        };
        const entry: ResolvedMsgAnchor = {
          lineKey: resolved.lineKey,
          anchor,
          ownAnchor,
          hunkKey: parseLineKeyHunk(resolved.lineKey),
        };
        recordMsgAnchor(msg.id, entry);
        anchoredEntries.push({ msg, resolved: entry });
      }
    }
  }

  // Pass 1b (Mailing List ONLY): propagate anchors along `parent_id` chains
  // ONLY for replies that genuinely carry zero `file_refs`, strictly guarding
  // revision/patch boundaries and refusing ambiguous inheritance from multi-ref
  // parents. GitHub PR uses `parent_id` purely for display grouping under the
  // PR body, so only matching non-empty `thread_id` may inherit PR inline anchors.
  const mergedLineKeyByOriginal = new Map<string, ResolvedMsgAnchor>();
  if (isMailingList) {
    let progressed = true;
    while (progressed) {
      progressed = false;
      for (const msg of allMessages) {
        if (
          msg.file_refs.length > 0 ||
          distinctAnchorsByMsgId.has(msg.id) ||
          !msg.parent_id
        ) {
          continue;
        }
        const parent = allMessagesById.get(msg.parent_id);
        if (!parent || !canInheritAcrossMessages(msg, parent)) {
          continue;
        }
        const uniqueParentAnchor = getUniqueMsgAnchor(parent.id);
        if (uniqueParentAnchor) {
          recordMsgAnchor(msg.id, uniqueParentAnchor);
          anchoredEntries.push({ msg, resolved: uniqueParentAnchor });
          progressed = true;
        }
      }
    }
  }

  // Pass 1c (Mailing List ONLY): merge neighboring same-hunk replies (within
  // ±3 lines of their parent's unique anchor in the same revision/patch/hunk)
  // into the parent's card tree, while keeping each node's independent
  // `ownAnchor` and recording the merge redirect so AI suggestions on the child
  // line join the same card without losing their own adoption line number.
  const findClusterTarget = (msg: DiscussionMessageDto, own: ResolvedMsgAnchor): ResolvedMsgAnchor => {
    if (!isMailingList) {
      return own;
    }
    let cursor: DiscussionMessageDto | undefined = msg;
    let current = own;
    const seen = new Set<string>([msg.id]);
    while (cursor?.parent_id && !seen.has(cursor.parent_id)) {
      seen.add(cursor.parent_id);
      const parent = allMessagesById.get(cursor.parent_id);
      if (!parent || !canInheritAcrossMessages(cursor, parent)) {
        break;
      }
      const parentEntry = getUniqueMsgAnchor(parent.id);
      if (
        parentEntry &&
        parentEntry.hunkKey !== null &&
        parentEntry.hunkKey === current.hunkKey &&
        parentEntry.anchor.side === current.anchor.side &&
        Math.abs(current.anchor.startLine - parentEntry.anchor.startLine) <= 3
      ) {
        cursor = parent;
        current = parentEntry;
        continue;
      }
      break;
    }
    return current;
  };

  for (const { msg, resolved } of anchoredEntries) {
    const target = findClusterTarget(msg, resolved);
    if (target.lineKey !== resolved.lineKey) {
      mergedLineKeyByOriginal.set(resolved.lineKey, target);
    }
    const cluster = ensureCluster(target.lineKey, target.anchor);
    cluster.messages.push(msg);
    // Store this node's anchor scoped specifically to THIS cluster card.
    if (!cluster.nodeAnchorByMsgId.has(msg.id)) {
      cluster.nodeAnchorByMsgId.set(msg.id, resolved.ownAnchor);
    }
  }

  // Pass 2: attach unresolved AI Shadow Review fixtures onto matching lines
  // (following any Mailing List branch merge redirect so co-located child
  // comments and AI suggestions stay in one card, while preserving the AI
  // fixture's own original `startLine`/`endLine` on adoption).
  for (const sug of aiSuggestions) {
    if (
      sug.itemId !== diff.item_id ||
      sug.revision !== diff.revision ||
      adoptedSuggestionIds.has(sug.id) ||
      dismissedSuggestionIds.has(sug.id)
    ) {
      continue;
    }
    const resolved = resolveAnchorToLineKey(diff, {
      itemId: diff.item_id,
      revision: diff.revision,
      filePath: normalizeRepoPath(sug.filePath),
      side: sug.side,
      startLine: sug.startLine,
      endLine: sug.endLine,
      patchIndex: sug.patchIndex,
      messageId: sug.messageId,
    });
    if (!resolved) {
      continue;
    }
    const anchor: MarginAnchorIdentity = {
      itemId: diff.item_id,
      revision: diff.revision,
      filePath: resolved.file.display_path,
      side: resolved.side,
      startLine: sug.startLine,
      endLine: sug.endLine,
      patchIndex: resolved.file.patch_index ?? sug.patchIndex,
      messageId: resolved.file.message_id ?? sug.messageId,
    };
    const redirected = mergedLineKeyByOriginal.get(resolved.lineKey);
    const cluster = redirected
      ? ensureCluster(redirected.lineKey, redirected.anchor)
      : ensureCluster(resolved.lineKey, anchor);
    cluster.suggestions.push(sug);
  }

  // Filter to currently expanded/visible rows ONLY at the final projection step
  // so collapsing a file never alters logical anchor identity or inheritance.
  const cards: MarginCardModel[] = [];
  for (const cluster of clusters.values()) {
    const rowIndex = flattened.lineKeyToRowIndex.get(cluster.lineKey);
    if (rowIndex === undefined) {
      continue;
    }
    const threadNodes = buildClusterThreadNodes(
      cluster.messages,
      allMessagesById,
      cluster.nodeAnchorByMsgId,
    );
    if (threadNodes.length === 0 && cluster.suggestions.length === 0) {
      continue;
    }
    const highestSeverity: MarginSeverity = cluster.suggestions.some(
      (s) => s.severity === "high",
    )
      ? "high"
      : "note";
    cards.push({
      id: `margin:${cluster.lineKey}`,
      lineKey: cluster.lineKey,
      anchor: cluster.anchor,
      threadNodes,
      suggestions: cluster.suggestions,
      highestSeverity,
      rowIndex,
    });
  }

  cards.sort((a, b) => {
    if (a.rowIndex !== b.rowIndex) {
      return a.rowIndex - b.rowIndex;
    }
    return a.id.localeCompare(b.id);
  });

  return cards;
}
