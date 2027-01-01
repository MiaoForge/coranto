import { FileIcon } from "./FileIcon";
import { tr, currentLocale } from "../i18n";
import { GithubAvatar } from "./GithubAvatar";
import { groupReviews } from "../utils/githubReview";
import { GithubReviewGroup } from "./GithubReviewGroup";
import {
  ImmersiveTranslatedBody,
  TranslateActionButton,
  useInlineTranslation,
} from "./InlineTranslation";
import { ReviewText } from "./ReviewText";
import { Fragment, type ReactNode, useLayoutEffect, useEffect, useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  ArrowDown,
  ArrowRight,
  ArrowUp,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  GitPullRequest,
  ListTree,
  ListChecks,
  X,
  MessageSquare,
  RefreshCw,
  Reply,
  RotateCw,
  Save,
  ShieldCheck,
  Sparkles,
} from "lucide-react";
import type {
  AuthorChecklistEntryDto,
  B4TrailersUpdateResponse,
  CollectedTrailerDto,
  DiscussionMessageDto,
  ItemDetailResponse,
  ItemDiscussionResponse,
  ProtocolKind,
  SaveReplyDraftRequest,
  TrailerProvenance,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import {
  type CodeAnchor,
  type ReplyTarget,
  useUiStore,
} from "../store/uiStore";
import { enqueueDraftOperation } from "../utils/draftQueue";
import {
  buildReplyTargetFromMessage,
  computeHiddenDescendantCounts,
  formatFileRefLabel,
  normalizeDiffSide,
  splitBodyWithFileLinks,
} from "../utils/discussion";

interface DiscussionTabProps {
  protocol: ProtocolKind;
  itemId: string;
  latestRevision: string;
  lastSeenUpdatedAt?: number | null;
  detail: ItemDetailResponse | null;
  discussion: ItemDiscussionResponse | null;
  isLoading: boolean;
  errorMessage: string | null;
  onJumpToCode: (anchor: CodeAnchor) => void;
  onCommentReply?: (message: DiscussionMessageDto, source: HTMLElement) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
}

function PrDescriptionCard({
  description,
  itemId,
  latestRevision,
  onCommentReply,
  onJumpToCode,
}: {
  description: DiscussionMessageDto;
  itemId: string;
  latestRevision: string;
  onCommentReply?: (message: DiscussionMessageDto, source: HTMLElement) => void;
  onJumpToCode: (anchor: CodeAnchor) => void;
}) {
  const translation = useInlineTranslation(description.body);
  return (
    <article aria-label={tr("PR 描述")} className="space-y-2">
      <header className="flex items-center gap-2 text-ui-sm text-[#62626B]">
        <GithubAvatar name={description.author_login || description.author_name} />
        <strong className="text-[#1D1D1F]">@{description.author_login || description.author_name}</strong>
        <span>{formatDate(description.sent_at)}</span>
        <div className="ml-auto flex items-center gap-1.5">
          {description.body.trim() && (
            <TranslateActionButton state={translation} />
          )}
          <button type="button" className="inline-flex items-center gap-1 hover:text-[#0062C4]"
            onClick={(event) => onCommentReply?.(description, event.currentTarget)}>
            <Reply size={14} />{tr("回复")}
          </button>
        </div>
      </header>
      <div className="text-ui leading-[1.7] [overflow-wrap:anywhere]">
        {description.body.trim() ? (
          <ImmersiveTranslatedBody state={translation} markdown>
            <ReviewText text={description.body} />
          </ImmersiveTranslatedBody>
        ) : (
          tr("暂无 PR 描述")
        )}
      </div>
      {description.file_refs.length > 0 && (
        <div className="flex flex-wrap gap-2">
          {description.file_refs.map((ref) => (
            <button key={formatFileRefLabel(ref)} type="button"
              className="font-mono-code text-ui-sm text-[#0062C4] hover:underline"
              onClick={() => onJumpToCode({
                itemId, revision: latestRevision, sourceRevision: description.revision,
                filePath: ref.path, startLine: ref.start_line, endLine: ref.end_line,
              })}>
              {formatFileRefLabel(ref)}
            </button>
          ))}
        </div>
      )}
    </article>
  );
}

function DiscussionMessageCard({
  msg,
  protocol,
  itemId,
  latestRevision,
  isNew,
  isCollapsed,
  hiddenReplies,
  visualDepth,
  indentPx,
  displayAuthor,
  reviewAnchor,
  statusTitle,
  defaultSummary,
  bodySegments,
  onToggleCollapse,
  onCommentReply,
  onReplyToFloor,
  onJumpToCode,
}: {
  msg: DiscussionMessageDto;
  protocol: ProtocolKind;
  itemId: string;
  latestRevision: string;
  isNew: boolean;
  isCollapsed: boolean;
  hiddenReplies: number;
  visualDepth: number;
  indentPx: number;
  displayAuthor: string;
  reviewAnchor: CodeAnchor | null;
  statusTitle: string | null;
  defaultSummary?: string;
  bodySegments: ReturnType<typeof splitBodyWithFileLinks>;
  onToggleCollapse: () => void;
  onCommentReply?: (message: DiscussionMessageDto, source: HTMLElement) => void;
  onReplyToFloor: (target: ReplyTarget) => void;
  onJumpToCode: (anchor: CodeAnchor) => void;
}) {
  const isMarkdown = protocol === "github_pr";
  const translation = useInlineTranslation(msg.body, isMarkdown);
  return (
    <li
      data-depth={msg.depth}
      style={{ marginLeft: `${indentPx}px` }}
      className={
        visualDepth > 0
          ? "pl-3 border-l-2 border-black/[0.07]"
          : ""
      }
    >
      <article className={`rounded-[10px] bg-white border shadow-[0_1px_2px_rgba(15,23,42,0.03)] overflow-hidden ${isNew ? "border-[#0071E3]/30 border-l-[3px] border-l-[#0071E3]" : "border-black/[0.07]"}`}>
        <header className={`px-4 py-2.5 hairline-b flex flex-wrap items-center justify-between gap-3 ${isNew ? "bg-[#0071E3]/[0.035]" : "bg-[#FAFAFC]"}`}>
          <div className="flex flex-wrap items-center gap-2 min-w-0">
            <button
              type="button"
              aria-expanded={!isCollapsed}
              aria-label={
                isCollapsed
                  ? tr("展开 {0} 的发言", displayAuthor)
                  : tr("折叠 {0} 的发言", displayAuthor)
              }
              className="p-0.5 rounded text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer shrink-0"
              onClick={onToggleCollapse}
            >
              {isCollapsed ? (
                <ChevronRight className="w-3.5 h-3.5" />
              ) : (
                <ChevronDown className="w-3.5 h-3.5" />
              )}
            </button>

            {protocol === "github_pr" && msg.author_login && <GithubAvatar name={msg.author_login}/>}
            <span className="text-ui-sm font-semibold text-[#1D1D1F] truncate">
              {displayAuthor}
            </span>
            {isNew && (
              <span className="rounded-full px-1.5 py-px text-[10.5px] font-semibold bg-[#0071E3]/[0.10] ring-1 ring-inset ring-[#0071E3]/20 text-[#0058B3] shrink-0">
                {tr("新")}
              </span>
            )}
            {msg.author_address && (
              <span className="hidden sm:inline font-mono-code text-[11px] text-[#86868B] truncate">
                &lt;{msg.author_address}&gt;
              </span>
            )}
            {msg.revision && (
              <span title={msg.revision} className="font-mono-code text-[11px] text-[#606067] bg-black/[0.04] px-1.5 py-0.5 rounded-[4px] truncate">
                {protocol === "github_pr" && /^[a-f0-9]{40}$/i.test(msg.revision)
                  ? msg.revision.slice(0, 10)
                  : msg.revision}
                {msg.patch_index !== undefined
                  ? ` · #${msg.patch_index}`
                  : ""}
              </span>
            )}
            {msg.is_resolved && (
              <span className="text-[10.5px] text-[#1A7F37] shrink-0">
                {tr("已解决")}
              </span>
            )}
            {msg.is_outdated && (
              <span className="text-[10.5px] text-[#86868B] shrink-0">
                {tr("已过时")}
              </span>
            )}
            <span className="text-[11px] text-[#86868B] shrink-0">
              {formatDate(msg.sent_at)}
            </span>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {isCollapsed && hiddenReplies > 0 && (
              <span className="text-[11px] text-[#86868B]">
                {tr("已隐藏")} {hiddenReplies} {tr("条回复")}
              </span>
            )}
            {!isCollapsed && msg.body.trim() && (
              <TranslateActionButton state={translation} />
            )}
            <button
              type="button"
              className="inline-flex items-center gap-1 px-2 py-0.5 rounded-[6px] text-[11.5px] font-medium text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] cursor-pointer"
              onClick={(event) =>
                protocol === "github_pr" && onCommentReply && !msg.thread_id
                  ? onCommentReply(msg, event.currentTarget)
                  : onReplyToFloor(
                  buildReplyTargetFromMessage(
                    protocol,
                    itemId,
                    latestRevision,
                    msg,
                  ),
                )
              }
            >
              <Reply className="w-3 h-3" />
              {tr("回复")}
            </button>
          </div>
        </header>

        {isCollapsed ? (
          <div className="px-4 py-2 text-[12px] text-[#6E6E73] truncate">
            {statusTitle ?? defaultSummary ?? firstSnippetLine(msg.body)}
          </div>
        ) : (
          <div className="px-4 py-2.5 space-y-2">
            {msg.subject && msg.depth === 0 && (
              <div className="text-[12px] font-medium text-[#6E6E73]">
                {msg.subject}
              </div>
            )}

            {reviewAnchor && (
              <button
                type="button"
                className="inline-flex items-center gap-1.5 font-mono-code text-[11.5px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-2 py-0.5 rounded-[5px] cursor-pointer"
                onClick={() => onJumpToCode(reviewAnchor)}
              >
                <GitPullRequest className="w-3 h-3" />
                {formatDiffAnchorLabel(
                  reviewAnchor.filePath,
                  reviewAnchor.startLine,
                  reviewAnchor.endLine,
                )}
              </button>
            )}

            <div className={`max-w-[96ch] text-ui text-[#1D1D1F] leading-[1.7] [overflow-wrap:anywhere] ${protocol === "github_pr" ? "" : "whitespace-pre-wrap"}`}>
              <ImmersiveTranslatedBody state={translation} markdown={isMarkdown}>
                {statusTitle ? (
                  <details className="whitespace-normal">
                    <summary className="cursor-pointer font-medium">{statusTitle}</summary>
                    <ReviewText text={msg.body
                      .replace(/<!--[\s\S]*?-->/g, "")
                      .replace(/<summary>.*?<\/summary>/gi, "")
                      .replace(/<\/?details>|<br\s*\/?>/gi, "").trim()} />
                  </details>
                ) : bodySegments.map((seg, idx) =>
                  seg.kind === "text" ? (
                    <Fragment key={idx}>
                      {protocol === "github_pr"
                        ? <ReviewText text={seg.text} />
                        : seg.text}
                    </Fragment>
                  ) : (
                    <button
                      key={idx}
                      type="button"
                      className="font-mono-code text-[12px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-1 rounded-[4px] cursor-pointer"
                      onClick={() =>
                        onJumpToCode({
                          itemId,
                          revision: latestRevision,
                          sourceRevision: msg.revision,
                          filePath: seg.ref.path,
                          startLine: seg.ref.start_line,
                          endLine: seg.ref.end_line,
                          messageId: msg.message_id,
                          threadId: msg.thread_id,
                          patchIndex: msg.patch_index,
                        })
                      }
                    >
                      {seg.text}
                    </button>
                  ),
                )}
              </ImmersiveTranslatedBody>
            </div>

            {msg.file_refs.length > 0 && (
              <div className="pt-1 flex flex-wrap items-center gap-1.5">
                {msg.file_refs.map((ref) => {
                  const label = formatFileRefLabel(ref);
                  return (
                    <button
                      key={`${msg.id}-chip-${label}`}
                      type="button"
                      className="inline-flex items-center gap-1 font-mono-code text-[11px] text-[#6E6E73] hover:text-[#0071E3] bg-black/[0.035] hover:bg-[#0071E3]/[0.08] px-1.5 py-0.5 rounded-[5px] transition-colors cursor-pointer"
                      onClick={() =>
                        onJumpToCode({
                          itemId,
                          revision: latestRevision,
                          sourceRevision: msg.revision,
                          filePath: ref.path,
                          startLine: ref.start_line,
                          endLine: ref.end_line,
                          messageId: msg.message_id,
                          threadId: msg.thread_id,
                          patchIndex: msg.patch_index,
                        })
                      }
                    >
                      <FileIcon path={ref.path} size={14} />
                      {label}
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </article>
    </li>
  );
}

function formatDate(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleString(currentLocale(), {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatDiffAnchorLabel(
  filePath: string,
  startLine: number,
  endLine?: number,
): string {
  return endLine !== undefined && endLine !== startLine
    ? `${filePath}:${startLine}-${endLine}`
    : `${filePath}:${startLine}`;
}

const llvmSummaryMarker = "<!--LLVM PR SUMMARY COMMENT-->";

function premergeReportTitle(login: string | null | undefined, body: string) {
  if (!/^github-actions(?:\[bot\])?$/i.test(login ?? "")) return undefined;
  const title = body.trimStart().match(
    /^<!--PREMERGE ADVISOR COMMENT:[^\n]*?-->\s*#+[ \t]+(?::[\w-]+:[ \t]+)?([^\r\n]+Test Results)/i,
  )?.[1];
  if (!title) return undefined;
  // Only read the summary bullets, since the log can contain unrelated test counts.
  const summary = body.split(/^##\s/m, 1)[0] ?? "";
  const count = summary.match(/^\* (\d+ tests? failed)/im)?.[1]
    ?? summary.match(/^\* (\d+ tests? passed)/im)?.[1];
  return count ? `${title} · ${count}` : title;
}

function firstSnippetLine(body: string): string {
  const line = body
    .split("\n")
    .map((l) => l.trim())
    .find((l) => l.length > 0 && !l.startsWith(">") && l !== llvmSummaryMarker);
  return line ?? body.trim().slice(0, 80);
}

function computeVisibleTreeMessages(
  messages: ReadonlyArray<DiscussionMessageDto>,
  collapsedIds: ReadonlySet<string>,
): DiscussionMessageDto[] {
  const byId = new Map<string, DiscussionMessageDto>();
  for (const m of messages) {
    byId.set(m.id, m);
  }
  return messages.filter((msg) => {
    let cursor = msg.parent_id;
    const seen = new Set<string>();
    while (cursor && !seen.has(cursor)) {
      seen.add(cursor);
      if (collapsedIds.has(cursor)) {
        return false;
      }
      cursor = byId.get(cursor)?.parent_id;
    }
    return true;
  });
}

function checklistKindLabel(kind: AuthorChecklistEntryDto["kind"]): string {
  switch (kind) {
    case "failing_check":
      return tr("CI 失败");
    case "reviewer_comment":
      return tr("审稿意见");
    case "reviewer_reply":
      return tr("审稿回复");
  }
}

function provenanceBadge(provenance: TrailerProvenance): {
  label: string;
  className: string;
} {
  switch (provenance) {
    case "community_collected_via_b4":
      return {
        label: tr("社区回填"),
        className:
          "bg-[#0071E3]/[0.09] text-[#0058B0] border border-[#0071E3]/20",
      };
    case "local_daemon_verified":
      return {
        label: tr("本地验证"),
        className:
          "bg-[#1A7F37]/[0.10] text-[#116329] border border-[#1A7F37]/20",
      };
    case "human_manual":
      return {
        label: tr("人工填写"),
        className: "bg-black/[0.05] text-[#4B4B50] border border-black/[0.08]",
      };
  }
}

function mergeDistinctTrailers(
  a: ReadonlyArray<CollectedTrailerDto>,
  b: ReadonlyArray<CollectedTrailerDto>,
): CollectedTrailerDto[] {
  const seen = new Set<string>();
  const out: CollectedTrailerDto[] = [];
  for (const t of [...a, ...b]) {
    const key = `${t.key.toLowerCase()}|${t.value.trim()}|${t.provenance}|${t.commit_sha ?? ""}`;
    if (!seen.has(key)) {
      seen.add(key);
      out.push(t);
    }
  }
  return out;
}

function ChecklistSurface({ modal, dismiss, children }: {
  modal: boolean;
  dismiss: () => void;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    const trigger = document.activeElement;
    if (typeof dialog.showModal === "function") dialog.showModal();
    else dialog.open = true;
    return () => {
      dialog.close?.();
      if (trigger instanceof HTMLElement) trigger.focus({ preventScroll: true });
    };
  }, [modal]);

  const surface = "rounded-[10px] bg-[#F7F7F9] border border-black/[0.06]";
  if (!modal) return (
    <section aria-label={tr("作者迭代清单")} className={surface + " overflow-hidden"}>{children}</section>
  );
  return (
    <dialog ref={ref} aria-label={tr("作者迭代清单")} aria-modal="true"
      onCancel={dismiss} onClick={event => { if (event.target === event.currentTarget) dismiss(); }}
      className={surface + " m-auto w-[min(800px,92vw)] max-h-[80vh] overflow-y-auto overscroll-contain p-0 shadow-xl backdrop:bg-black/20 [&>div:first-child]:sticky [&>div:first-child]:top-0 [&>div:first-child]:z-10 [&>div:first-child]:bg-[#F7F7F9]"}>
      {children}
    </dialog>
  );
}

export function DiscussionTab({
  protocol,
  itemId,
  latestRevision,
  lastSeenUpdatedAt = null,
  detail,
  discussion,
  isLoading,
  errorMessage,
  onJumpToCode,
  onReplyToFloor,
  onCommentReply,
}: DiscussionTabProps) {
  const queryClient = useQueryClient();
  const viewMode = useUiStore((s) => s.discussionViewMode);
  const setViewMode = useUiStore((s) => s.setDiscussionViewMode);
  const order = useUiStore((s) => s.preferences.prCommentOrder);
  const updatePreferences = useUiStore((s) => s.updatePreferences);
  const direction = protocol === "github_pr" && order === "newest" ? -1 : 1;
  const iterationResult = useUiStore(
    (s) => s.authorIterationsByItem[itemId] ?? null,
  );
  const editableChangelog = useUiStore(
    (s) => s.authorChangelogsByItem[itemId] ?? "",
  );
  const setAuthorIterationResult = useUiStore((s) => s.setAuthorIterationResult);
  const setAuthorChangelogDraft = useUiStore((s) => s.setAuthorChangelogDraft);
  const notifySuccess = useUiStore((s) => s.notifySuccess);
  const [foldOverrides, setFoldOverrides] = useState(new Map<string, boolean>());

  const description = protocol === "github_pr"
    ? discussion?.messages.find((m) => m.id === `pr-body:${itemId}`)
    : undefined;
  const messages = useMemo(() => {
    const rows = discussion?.messages ?? [];
    return description ? rows.filter((m) => m !== description) : rows;
  }, [discussion?.messages, description]);

  const defaultSummaries = useMemo(() => {
    const summaries = new Map<string, string>();
    if (protocol !== "github_pr") return summaries;
    for (const msg of messages) {
      if (msg.author_login?.toLowerCase() === "llvmorg-github-actions"
        && msg.body.trimStart().startsWith(llvmSummaryMarker)) {
        summaries.set(msg.id, firstSnippetLine(msg.body));
      } else {
        const title = premergeReportTitle(msg.author_login, msg.body);
        if (title) summaries.set(msg.id, title);
      }
    }
    return summaries;
  }, [messages, protocol]);

  const collapsedIds = useMemo(() => {
    const ids = new Set<string>();
    for (const msg of messages) {
      if (foldOverrides.get(msg.id) ?? defaultSummaries.has(msg.id)) ids.add(msg.id);
    }
    return ids;
  }, [messages, defaultSummaries, foldOverrides]);

  const descendantCounts = useMemo(
    () =>
      viewMode === "tree"
        ? computeHiddenDescendantCounts(messages)
        : new Map<string, number>(),
    [messages, viewMode],
  );

  const { visibleMessages, reviews } = useMemo(() => {
    if (viewMode === "chronological") {
      return {
        visibleMessages: [...messages].sort(
          (a, b) => direction * (a.sent_at - b.sent_at) || a.id.localeCompare(b.id),
        ),
        reviews: null,
      };
    }
    const tree = computeVisibleTreeMessages(messages, collapsedIds);
    if (protocol !== "github_pr") return { visibleMessages: tree, reviews: null };

    // Group in daemon order first: later replies can have their own review IDs.
    const reviews = detail ? groupReviews(tree) : null;
    const blocks: { time: number; rows: DiscussionMessageDto[] }[] = [];
    const parents = new Map<string, DiscussionMessageDto[]>();
    for (const message of tree) {
      const group = reviews?.get(message.id);
      if (group === null) continue;
      const parent = message.parent_id && parents.get(message.parent_id);
      if (parent) {
        parent.push(message);
        parents.set(message.id, parent);
      } else {
        const rows = [message];
        blocks.push({ time: group?.summary?.sent_at ?? message.sent_at, rows });
        parents.set(message.id, rows);
      }
    }
    blocks.sort((a, b) => direction * (a.time - b.time));
    return { visibleMessages: blocks.flatMap((block) => block.rows), reviews };
  }, [viewMode, messages, collapsedIds, protocol, detail, direction]);

  const toggleCollapse = (id: string) => {
    setFoldOverrides(prev => new Map(prev).set(id, !collapsedIds.has(id)));
  };

  const expandAll = () => setFoldOverrides(new Map(messages.map(m => [m.id, false])));
  const collapseAll = () => setFoldOverrides(new Map(messages.map(m => [m.id, true])));

  const [checklistOpen, setChecklistOpen] = useState(false);
  const checklist =
    detail?.item.role === "authored" ? detail.author_checklist : undefined;

  const [selectedFeedbackIds, setSelectedFeedbackIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [extraInstruction, setExtraInstruction] = useState("");
  const [iteratingItemId, setIteratingItemId] = useState<string | null>(null);
  const [syncingTrailersItemId, setSyncingTrailersItemId] = useState<
    string | null
  >(null);
  const [savingChangelogItemId, setSavingChangelogItemId] = useState<
    string | null
  >(null);
  const [changelogSavedNotice, setChangelogSavedNotice] = useState<
    string | null
  >(null);
  const [authorError, setAuthorError] = useState<string | null>(null);
  const [trailerResult, setTrailerResult] =
    useState<B4TrailersUpdateResponse | null>(null);

  const activeItemIdRef = useRef(itemId);
  const iterationSeqRef = useRef(0);
  const trailersSeqRef = useRef(0);
  const saveChangelogSeqRef = useRef(0);
  const lastChecklistKeyRef = useRef<string | null>(null);

  useEffect(() => {
    activeItemIdRef.current = itemId;
  }, [itemId]);

  const checklistEntryIds = useMemo(
    () => checklist?.entries.map((e) => e.id) ?? [],
    [checklist?.entries],
  );
  const checklistEntryKey = `${itemId}:${checklistEntryIds.join(",")}`;

  useEffect(() => {
    if (lastChecklistKeyRef.current === checklistEntryKey) {
      return;
    }
    lastChecklistKeyRef.current = checklistEntryKey;
    const ids = checklist?.entries.map((e) => e.id) ?? [];
    setSelectedFeedbackIds(new Set(ids));
  }, [checklistEntryKey, checklist?.entries]);

  useEffect(() => {
    iterationSeqRef.current += 1;
    trailersSeqRef.current += 1;
    saveChangelogSeqRef.current += 1;
    setChecklistOpen(false);
    setTrailerResult(null);
    setAuthorError(null);
    setChangelogSavedNotice(null);
    setExtraInstruction("");
    setIteratingItemId(null);
    setSyncingTrailersItemId(null);
    setSavingChangelogItemId(null);
  }, [itemId]);

  const isIterating = iteratingItemId === itemId;
  const isSyncingTrailers = syncingTrailersItemId === itemId;
  const isSavingChangelog = savingChangelogItemId === itemId;

  const invalidateAuthorCaches = (targetItemId: string) => {
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDetail(targetItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDraft(targetItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDiff(targetItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDiscussion(targetItemId),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.worktrees,
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.seriesPrep(targetItemId),
    });
  };

  const toggleFeedbackSelection = (entryId: string) => {
    setSelectedFeedbackIds((prev) => {
      const next = new Set(prev);
      if (next.has(entryId)) {
        next.delete(entryId);
      } else {
        next.add(entryId);
      }
      return next;
    });
  };

  const handleRunIteration = async () => {
    if (isIterating || isSyncingTrailers) {
      return;
    }
    const ids = checklistEntryIds.filter((id) => selectedFeedbackIds.has(id));
    if (ids.length === 0 && extraInstruction.trim().length === 0) {
      setAuthorError(tr("请至少勾选一项审稿意见，或填写补充修改指令。"));
      return;
    }
    const reqItemId = itemId;
    const reqSeq = (iterationSeqRef.current += 1);
    setAuthorError(null);
    setIteratingItemId(reqItemId);
    try {
      const result = await apiClient.iterateAuthor(reqItemId, {
        selected_feedback_ids: ids,
        extra_instruction: extraInstruction.trim() || undefined,
        explicit_confirm: false,
      });
      if (
        activeItemIdRef.current !== reqItemId ||
        iterationSeqRef.current !== reqSeq
      ) {
        return;
      }
      setAuthorIterationResult(reqItemId, result);
      setChangelogSavedNotice(null);
      invalidateAuthorCaches(reqItemId);
    } catch (err) {
      if (
        activeItemIdRef.current !== reqItemId ||
        iterationSeqRef.current !== reqSeq
      ) {
        return;
      }
      setAuthorError(
        err instanceof Error ? err.message : tr("Agent 修改并升版失败"),
      );
    } finally {
      if (
        activeItemIdRef.current === reqItemId &&
        iterationSeqRef.current === reqSeq
      ) {
        setIteratingItemId(null);
      }
    }
  };

  const handleSyncTrailers = async () => {
    if (isSyncingTrailers || isIterating) {
      return;
    }
    const reqItemId = itemId;
    const reqSeq = (trailersSeqRef.current += 1);
    setAuthorError(null);
    setSyncingTrailersItemId(reqItemId);
    try {
      const result = await apiClient.syncB4Trailers(reqItemId, {
        explicit_confirm: false,
      });
      if (
        activeItemIdRef.current !== reqItemId ||
        trailersSeqRef.current !== reqSeq
      ) {
        return;
      }
      setTrailerResult(result);
      invalidateAuthorCaches(reqItemId);
    } catch (err) {
      if (
        activeItemIdRef.current !== reqItemId ||
        trailersSeqRef.current !== reqSeq
      ) {
        return;
      }
      setAuthorError(
        err instanceof Error ? err.message : tr("b4 trailers -u 同步失败"),
      );
    } finally {
      if (
        activeItemIdRef.current === reqItemId &&
        trailersSeqRef.current === reqSeq
      ) {
        setSyncingTrailersItemId(null);
      }
    }
  };

  const handleSaveChangelog = async () => {
    if (isSavingChangelog) {
      return;
    }
    const trimmed = editableChangelog.trim();
    if (!trimmed) {
      setAuthorError(tr("Changelog 内容不能为空。"));
      return;
    }
    const reqItemId = itemId;
    const reqProtocol = protocol;
    const reqSeq = (saveChangelogSeqRef.current += 1);
    const nextRevLabel =
      iterationResult?.version_bump.next_revision ?? latestRevision;
    setAuthorError(null);
    setChangelogSavedNotice(null);
    setSavingChangelogItemId(reqItemId);
    try {
      if (reqProtocol === "mailing_list") {
        const prep = await apiClient.getSeriesPrep(reqItemId);
        const versionMatch = /^v?(\d+)$/i.exec(nextRevLabel.trim());
        const parsedVersion = versionMatch
          ? Number.parseInt(versionMatch[1] ?? "", 10)
          : NaN;
        const nextVersion = Number.isFinite(parsedVersion)
          ? Math.max(prep.cover_letter.version, parsedVersion)
          : prep.cover_letter.version;
        const entryVersion = nextRevLabel.trim() || `v${nextVersion}`;
        const existingIdx = prep.cover_letter.changelog.findIndex(
          (entry) => entry.version === entryVersion,
        );
        const nextChangelog =
          existingIdx >= 0
            ? prep.cover_letter.changelog.map((entry, idx) =>
                idx === existingIdx
                  ? { version: entryVersion, notes: trimmed }
                  : entry,
              )
            : [
                ...prep.cover_letter.changelog,
                { version: entryVersion, notes: trimmed },
              ];
        await apiClient.saveCoverLetter(reqItemId, {
          subject: prep.cover_letter.subject,
          version: nextVersion,
          body_72col: prep.cover_letter.body_72col,
          changelog: nextChangelog,
          to: prep.cover_letter.to,
          cc: prep.cover_letter.cc,
          trailers: prep.cover_letter.trailers,
          base_ref: prep.cover_letter.base_ref,
        });
        await queryClient.invalidateQueries({
          queryKey: queryKeys.seriesPrep(reqItemId),
        });
        if (
          activeItemIdRef.current !== reqItemId ||
          saveChangelogSeqRef.current !== reqSeq
        ) {
          return;
        }
        const msg = tr("已将编辑后的 Changelog 保存至 Cover Letter 草稿");
        setChangelogSavedNotice(msg);
        notifySuccess(msg);
      } else {
        const saved = await enqueueDraftOperation(reqItemId, async () => {
          const { draft: existing } = await apiClient.getReplyDraft(reqItemId);
          const payload: SaveReplyDraftRequest = {
            target_revision: existing?.target_revision ?? nextRevLabel,
            to: [],
            cc: [],
            review_decision: existing?.review_decision ?? "comment",
            body_text: trimmed,
            inline_comments: existing?.inline_comments ?? [],
            dismissed_inline_ids: existing?.dismissed_inline_ids ?? [],
            trim_context: false,
            trailers: [],
          };
          return apiClient.saveReplyDraft(reqItemId, payload);
        });
        queryClient.setQueryData(queryKeys.itemDraft(reqItemId), {
          draft: saved.draft,
        });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemDraft(reqItemId),
        });
        if (
          activeItemIdRef.current !== reqItemId ||
          saveChangelogSeqRef.current !== reqSeq
        ) {
          return;
        }
        const msg = tr("已将编辑后的 Changelog 保存至回信草稿");
        setChangelogSavedNotice(msg);
        notifySuccess(msg);
      }
    } catch (err) {
      if (
        activeItemIdRef.current !== reqItemId ||
        saveChangelogSeqRef.current !== reqSeq
      ) {
        return;
      }
      setAuthorError(
        err instanceof Error ? err.message : tr("保存 Changelog 失败"),
      );
    } finally {
      if (
        activeItemIdRef.current === reqItemId &&
        saveChangelogSeqRef.current === reqSeq
      ) {
        setSavingChangelogItemId(null);
      }
    }
  };

  const combinedTrailers = useMemo(
    () =>
      mergeDistinctTrailers(
        trailerResult?.trailers ?? [],
        iterationResult?.trailers ?? [],
      ),
    [iterationResult?.trailers, trailerResult?.trailers],
  );

  const selectedCount = checklistEntryIds.filter((id) =>
    selectedFeedbackIds.has(id),
  ).length;
  const canIterate =
    !isIterating &&
    !isSyncingTrailers &&
    (selectedCount > 0 || extraInstruction.trim().length > 0);

  return (
    <div className="space-y-4">
      {description && (
        <PrDescriptionCard
          description={description}
          itemId={itemId}
          latestRevision={latestRevision}
          onCommentReply={onCommentReply}
          onJumpToCode={onJumpToCode}
        />
      )}
      {checklist && (protocol !== "github_pr" || checklistOpen) && (
        <ChecklistSurface modal={protocol === "github_pr"} dismiss={() => setChecklistOpen(false)}>
          <div className="px-4 py-3 hairline-b flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <CheckCircle2 className="w-4 h-4 text-[#1D1D1F]" />
              <h2 className="text-[13.5px] font-semibold text-[#1D1D1F]">
                {tr("作者迭代清单")}
              </h2>
              <span className="text-[11.5px] text-[#6E6E73]">
                {checklist.failing_check_count} {tr("项 CI 失败 ·")}{" "}
                {checklist.feedback_comment_count} {tr("条审稿意见")}
              </span>
            </div>
            <span className="inline-flex items-center gap-1 text-[11px] text-[#6E6E73]">
              <ShieldCheck className="w-3.5 h-3.5 text-[#1A7F37]" />
              {tr("仅在本地修改，不会自动推送或发信")}
            </span>
            {protocol === "github_pr" && (
              <button type="button" aria-label={tr("关闭")} onClick={() => setChecklistOpen(false)}
                className="rounded-md p-1 text-slate-500 hover:bg-black/5">
                <X size={16} />
              </button>
            )}
          </div>

          {checklist.entries.length === 0 ? (
            <div className="px-4 py-4 text-[12.5px] text-[#6E6E73]">
              {tr("暂无待处理意见或失败的 CI 检查")}
            </div>
          ) : (
            <ul className="divide-y divide-black/[0.05]">
              {checklist.entries.map((entry) => {
                const isChecked = selectedFeedbackIds.has(entry.id);
                const entryAnchor: CodeAnchor | null =
                  entry.file_path && entry.start_line !== undefined
                    ? {
                        itemId,
                        revision: latestRevision,
                        filePath: entry.file_path,
                        startLine: entry.start_line,
                        endLine: entry.end_line,
                      }
                    : null;
                return (
                  <li
                    key={entry.id}
                    className="px-4 py-3 flex items-start justify-between gap-3 bg-white/60"
                  >
                    <div className="flex items-start gap-2.5 min-w-0">
                      <input
                        type="checkbox"
                        aria-label={tr("选择意见：{0}", entry.title)}
                        checked={isChecked}
                        onChange={() => toggleFeedbackSelection(entry.id)}
                        className="mt-[3px] h-3.5 w-3.5 rounded accent-[#0071E3] cursor-pointer shrink-0"
                      />
                      <AlertCircle
                        className={`w-3.5 h-3.5 mt-[3px] shrink-0 ${
                          entry.kind === "failing_check"
                            ? "text-[#CF222E]"
                            : "text-[#0071E3]"
                        }`}
                      />
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5 text-[12.5px]">
                          <span className="font-medium text-[#1D1D1F]">
                            {entry.title}
                          </span>
                          <span className="text-[11px] text-[#86868B]">
                            {checklistKindLabel(entry.kind)}
                          </span>
                          {entry.author && (
                            <span className="text-[11px] text-[#6E6E73]">
                              · {entry.author}
                            </span>
                          )}
                        </div>
                        {entry.body && (
                          <div className="mt-1 text-[12px] text-[#6E6E73] line-clamp-2 leading-[1.5]">
                            {protocol === "github_pr" ? <ReviewText text={entry.body} /> : entry.body}
                          </div>
                        )}
                        <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                          {entryAnchor && (
                            <button
                              type="button"
                              className="inline-flex items-center gap-1 font-mono-code text-[11px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-1.5 py-0.5 rounded-[5px] cursor-pointer"
                              onClick={() => onJumpToCode(entryAnchor)}
                            >
                              <FileIcon path={entryAnchor.filePath} size={14} />
                              {formatDiffAnchorLabel(
                                entryAnchor.filePath,
                                entryAnchor.startLine,
                                entryAnchor.endLine,
                              )}
                            </button>
                          )}
                          {entry.file_refs.map((ref) => (
                            <button
                              key={`${entry.id}-${formatFileRefLabel(ref)}`}
                              type="button"
                              className="inline-flex items-center gap-1 font-mono-code text-[11px] text-[#0071E3] hover:underline bg-[#0071E3]/[0.07] px-1.5 py-0.5 rounded-[5px] cursor-pointer"
                              onClick={() =>
                                onJumpToCode({
                                  itemId,
                                  revision: latestRevision,
                                  filePath: ref.path,
                                  startLine: ref.start_line,
                                  endLine: ref.end_line,
                                })
                              }
                            >
                              {formatFileRefLabel(ref)}
                            </button>
                          ))}
                        </div>
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

          <div className="px-4 py-3 border-t border-black/[0.06] bg-white/80 space-y-2.5">
            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                aria-label={tr("补充修改指令")}
                value={extraInstruction}
                onChange={(e) => setExtraInstruction(e.target.value)}
                placeholder={tr("可选：补充给 Agent 的本地修改说明…")}
                className="flex-1 min-w-[200px] px-2.5 py-1.5 rounded-[7px] text-[12px] bg-white border border-black/[0.10] text-[#1D1D1F] placeholder:text-[#86868B] focus:outline-none focus:border-[#0071E3]"
              />
              <button
                type="button"
                disabled={!canIterate}
                onClick={() => void handleRunIteration()}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12px] font-medium text-white bg-[#1D1D1F] hover:bg-[#323236] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer transition-colors"
              >
                <Sparkles className="w-3.5 h-3.5" />
                {isIterating
                  ? tr("Agent 修改中…")
                  : "Let Agent fix per feedback & bump version"}
              </button>
              <button
                type="button"
                disabled={isSyncingTrailers || isIterating}
                onClick={() => void handleSyncTrailers()}
                className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] text-[12px] font-medium text-[#1D1D1F] bg-black/[0.05] hover:bg-black/[0.09] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer transition-colors"
              >
                <RefreshCw
                  className={`w-3.5 h-3.5 ${isSyncingTrailers ? "animate-spin" : ""}`}
                />
                {isSyncingTrailers
                  ? tr("同步 Trailers…")
                  : "Sync community trailers (b4 trailers -u)"}
              </button>
            </div>

            {authorError && (
              <div
                role="alert"
                className="px-3 py-2 rounded-[7px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
              >
                {authorError}
              </div>
            )}

            {iterationResult && (
              <div
                aria-label={tr("作者迭代结果")}
                className="rounded-[8px] bg-[#FBFBFD] border border-black/[0.08] p-3 space-y-2.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 text-[12px]">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono-code font-semibold text-[#1D1D1F] inline-flex items-center gap-1">
                      {iterationResult.version_bump.previous_revision}
                      <ArrowRight className="w-3 h-3 text-[#86868B]" />
                      {iterationResult.version_bump.next_revision}
                    </span>
                    {iterationResult.verification && (
                      <span
                        className={`inline-flex items-center gap-1 px-1.5 py-0.5 rounded-[5px] text-[11px] font-medium ${
                          provenanceBadge(
                            iterationResult.verification.provenance,
                          ).className
                        }`}
                      >
                        {
                          provenanceBadge(
                            iterationResult.verification.provenance,
                          ).label
                        }
                        ·{" "}
                        {iterationResult.verification.passed
                          ? tr("验证通过")
                          : tr("验证失败")}
                      </span>
                    )}
                  </div>
                  <span className="text-[11px] text-[#6E6E73]">
                    {tr("已预填至草稿")} {iterationResult.draft_id} {tr("· 未推送/未发信")}
                  </span>
                </div>

                <label className="block space-y-1">
                  <span className="text-[11.5px] font-medium text-[#6E6E73]">
                    {tr("生成的 Changelog（可编辑）")}
                  </span>
                  <textarea
                    aria-label={tr("生成的 Changelog")}
                    value={editableChangelog}
                    onChange={(e) => {
                      setAuthorChangelogDraft(itemId, e.target.value);
                      setChangelogSavedNotice(null);
                    }}
                    rows={5}
                    className="w-full font-mono-code text-[11.5px] leading-[1.5] p-2.5 rounded-[7px] bg-white border border-black/[0.10] text-[#1D1D1F] focus:outline-none focus:border-[#0071E3]"
                  />
                </label>

                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[11px] text-[#1A7F37]">
                    {changelogSavedNotice ?? ""}
                  </span>
                  <button
                    type="button"
                    disabled={isSavingChangelog || editableChangelog.trim().length === 0}
                    onClick={() => void handleSaveChangelog()}
                    className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium text-[#1D1D1F] bg-black/[0.05] hover:bg-black/[0.09] disabled:opacity-45 disabled:cursor-not-allowed cursor-pointer transition-colors"
                  >
                    <Save className="w-3 h-3" />
                    {isSavingChangelog
                      ? tr("保存中…")
                      : protocol === "mailing_list"
                        ? tr("保存 Changelog 到 Cover Letter")
                        : tr("保存 Changelog 到回信草稿")}
                  </button>
                </div>

                {iterationResult.modified_files.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-[#6E6E73]">
                    <span>{tr("修改文件：")}</span>
                    {iterationResult.modified_files.map((path) => (
                      <span
                        key={path}
                        className="font-mono-code bg-black/[0.04] px-1.5 py-0.5 rounded-[4px]"
                      >
                        {path}
                      </span>
                    ))}
                  </div>
                )}
              </div>
            )}

            {combinedTrailers.length > 0 && (
              <div
                aria-label={tr("已收集的 Trailers")}
                className="rounded-[8px] bg-[#FBFBFD] border border-black/[0.08] p-3 space-y-2"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-[#6E6E73]">
                  <span className="font-medium text-[#1D1D1F]">
                    {tr("已收集的 Trailers（共")} {combinedTrailers.length} {tr("条）")}
                  </span>
                  {trailerResult && (
                    <span>
                      {tr("社区回填")} {trailerResult.community_count} {tr("· 本地验证")}{" "}
                      {trailerResult.local_verified_count} {tr("· 人工填写")}{" "}
                      {trailerResult.human_manual_count}
                    </span>
                  )}
                </div>
                <ul className="space-y-1.5">
                  {combinedTrailers.map((trailer, idx) => {
                    const badge = provenanceBadge(trailer.provenance);
                    return (
                      <li
                        key={`${trailer.key}-${trailer.value}-${trailer.provenance}-${idx}`}
                        className="flex flex-wrap items-center justify-between gap-2 text-[12px] bg-white rounded-[6px] px-2.5 py-1.5 border border-black/[0.06]"
                      >
                        <span className="font-mono-code text-[#1D1D1F] break-all">
                          {trailer.key}: {trailer.value}
                        </span>
                        <span
                          className={`px-1.5 py-0.5 rounded-[5px] text-[10.5px] font-medium shrink-0 ${badge.className}`}
                        >
                          {badge.label}
                        </span>
                      </li>
                    );
                  })}
                </ul>
              </div>
            )}
          </div>
        </ChecklistSurface>
      )}

      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-3">
          <div
            role="group"
            aria-label={tr("讨论排序模式")}
            className="seg-track shrink-0"
          >
            <button
              type="button"
              aria-pressed={viewMode === "tree"}
              className={`seg-btn flex items-center gap-1.5 ${viewMode === "tree" ? "active" : ""}`}
              onClick={() => setViewMode("tree")}
            >
              <ListTree className="w-3.5 h-3.5" />
              {tr("对话树")}
            </button>
            <button
              type="button"
              aria-pressed={viewMode === "chronological"}
              className={`seg-btn flex items-center gap-1.5 ${viewMode === "chronological" ? "active" : ""}`}
              onClick={() => setViewMode("chronological")}
            >
              <Clock className="w-3.5 h-3.5" />
              {tr("时间顺序")}
            </button>
          </div>
          {protocol === "github_pr" && (
            <div role="group" aria-label={tr("评论排序")} className="seg-track shrink-0">
              <button type="button" aria-pressed={order === "newest"}
                className={`seg-btn flex items-center gap-1.5 ${order === "newest" ? "active" : ""}`}
                onClick={() => updatePreferences({ prCommentOrder: "newest" })}>
                <ArrowDown size={14} />{tr("最新在前")}
              </button>
              <button type="button" aria-pressed={order === "oldest"}
                className={`seg-btn flex items-center gap-1.5 ${order === "oldest" ? "active" : ""}`}
                onClick={() => updatePreferences({ prCommentOrder: "oldest" })}>
                <ArrowUp size={14} />{tr("最早在前")}
              </button>
            </div>
          )}
        </div>

        <div className="flex items-center gap-1.5">
          {protocol === "github_pr" && checklist && (
            <button type="button" aria-label={tr("作者迭代清单")} title={tr("作者迭代清单")}
              aria-haspopup="dialog" onClick={() => setChecklistOpen(true)}
              className="rounded-md p-1.5 text-[#6E6E73] hover:bg-black/[0.04] hover:text-[#1D1D1F] cursor-pointer">
              <ListChecks size={16} />
            </button>
          )}
          <button
            type="button"
            className="px-2.5 py-1 rounded-[6px] text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
            onClick={expandAll}
          >
            {tr("展开全部")}
          </button>
          <button
            type="button"
            className="px-2.5 py-1 rounded-[6px] text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
            onClick={collapseAll}
          >
            {tr("折叠全部")}
          </button>
        </div>
      </div>

      {isLoading && (
        <div className="py-10 text-center text-[12.5px] text-[#86868B] flex items-center justify-center gap-2">
          <RotateCw className="w-3.5 h-3.5 animate-spin" />
          {tr("正在加载讨论线程…")}
        </div>
      )}

      {!isLoading && errorMessage && (
        <div
          role="alert"
          className="px-4 py-3 rounded-[9px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12.5px] text-[#7C1D24]"
        >
          {errorMessage}
        </div>
      )}

      {!isLoading && !errorMessage && messages.length === 0 && (
        <div className="rounded-[10px] bg-[#F7F7F9] border border-black/[0.06] px-5 py-8 text-center text-[13px] text-[#6E6E73]">
          <MessageSquare className="w-4 h-4 mx-auto mb-2 text-[#86868B]" />
          {tr("暂无讨论")}
        </div>
      )}

      {!isLoading && !errorMessage && visibleMessages.length > 0 && (() => {
        const isMsgNew = (msg: DiscussionMessageDto) => {
          if (lastSeenUpdatedAt == null) return false;
          const group = reviews?.get(msg.id);
          if (group) {
            if (group.summary && group.summary.sent_at > lastSeenUpdatedAt) {
              return true;
            }
            for (const thread of group.threads.values()) {
              if (thread.some((c) => c.sent_at > lastSeenUpdatedAt)) {
                return true;
              }
            }
            return false;
          }
          return msg.sent_at > lastSeenUpdatedAt;
        };
        const newCount = visibleMessages.filter(isMsgNew).length;
        const firstNewIndex = newCount > 0 ? visibleMessages.findIndex(isMsgNew) : -1;
        return (
        <ol aria-label={tr("讨论楼层列表")} className="space-y-2.5">
          {visibleMessages.map((msg, idx) => {
            const isNew = isMsgNew(msg);
            const showNewDivider = idx === firstNewIndex && newCount > 0;
            const divider = showNewDivider ? (
              <li key={`new-divider-${msg.id}`} role="separator" aria-label={tr("上次查看后的新消息")} className="flex items-center gap-3 py-1.5">
                <span className="h-px flex-1 bg-gradient-to-r from-transparent via-[#0071E3]/30 to-[#0071E3]/40" />
                <span className="inline-flex items-center gap-1.5 rounded-full bg-[#0071E3]/[0.08] ring-1 ring-inset ring-[#0071E3]/18 px-3 py-0.5 text-[11px] font-medium text-[#0058B3]">
                  <span className="size-1.5 rounded-full bg-[#0071E3]" />
                  {tr("上次查看后的新消息")} ({newCount})
                </span>
                <span className="h-px flex-1 bg-gradient-to-l from-transparent via-[#0071E3]/30 to-[#0071E3]/40" />
              </li>
            ) : null;
            const group = reviews?.get(msg.id);
            if (group && detail) {
              return (
                <Fragment key={msg.id}>
                  {divider}
                  <div className={isNew ? "rounded-[10px] ring-1 ring-[#0071E3]/35" : undefined}>
                    <GithubReviewGroup group={group} detail={detail} onJumpToCode={onJumpToCode}/>
                  </div>
                </Fragment>
              );
            }
            const isCollapsed = collapsedIds.has(msg.id);
            const hiddenReplies =
              viewMode === "tree" ? descendantCounts.get(msg.id) ?? 0 : 0;
            const visualDepth =
              viewMode === "tree" ? Math.min(Math.max(0, msg.depth - (description ? 1 : 0)), 5) : 0;
            const indentPx = visualDepth * 20;
            const displayAuthor = msg.author_login
              ? `@${msg.author_login}`
              : msg.author_name;
            const reviewAnchor: CodeAnchor | null =
              msg.file_path && msg.start_line !== undefined
                ? {
                    itemId,
                    revision: latestRevision,
                    sourceRevision: msg.revision,
                    filePath: msg.file_path,
                    side: normalizeDiffSide(msg.diff_side),
                    startLine: msg.start_line,
                    endLine: msg.end_line,
                    threadId: msg.thread_id,
                    messageId: msg.message_id,
                    patchIndex: msg.patch_index,
                  }
                : null;
            const statusPost = protocol === "github_pr" &&
              /^chatgpt-codex-connector(?:\[bot\])?$/i.test(msg.author_login ?? msg.author_name) &&
              msg.body.trimStart().startsWith("<!-- codex-pull-request-review-summary -->");
            const statusTitle = statusPost
              ? msg.body.match(/<summary>(.*?)<\/summary>/i)?.[1]?.replace(/<[^>]+>/g, "") ?? tr("Codex 评审状态")
              : null;
            const bodySegments = splitBodyWithFileLinks(msg.body, msg.file_refs);

            return (
              <Fragment key={msg.id}>
              {divider}
              <DiscussionMessageCard
                msg={msg}
                protocol={protocol}
                itemId={itemId}
                latestRevision={latestRevision}
                isNew={isNew}
                isCollapsed={isCollapsed}
                hiddenReplies={hiddenReplies}
                visualDepth={visualDepth}
                indentPx={indentPx}
                displayAuthor={displayAuthor}
                reviewAnchor={reviewAnchor}
                statusTitle={statusTitle}
                defaultSummary={defaultSummaries.get(msg.id)}
                bodySegments={bodySegments}
                onToggleCollapse={() => toggleCollapse(msg.id)}
                onCommentReply={onCommentReply}
                onReplyToFloor={onReplyToFloor}
                onJumpToCode={onJumpToCode}
              />
              </Fragment>
            );
          })}
        </ol>
        );
      })()}
    </div>
  );
}
