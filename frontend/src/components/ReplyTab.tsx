import { tr } from "../i18n";
import {decisionLabels, githubSubmissionStatusBadge} from "../utils/githubReview";
import { refreshReview } from "../utils/refreshReview";
import { ReviewEditor } from "./ReviewEditor";
import { GithubReviewPreview } from "./GithubReviewPreview";
import { isSafeHttpUrl } from "../utils/links";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  CheckCircle2,
  ExternalLink,
  Languages,
  LoaderCircle,
  Lock,
  RefreshCw,
  RotateCcw,
  Send,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import {
  DraftTranslationPanel,
  useDraftTranslation,
} from "./InlineTranslation";
import type {
  DiscussionMessageDto,
  DraftDryRunResponse,
  DraftInlineCommentDto,
  GithubReviewDecision,
  InboxItemSummaryDto,
  ItemDiffResponse,
  ItemDiscussionResponse,
  MailTrailer,
  OutboundMailDeliveryDto,
  OutboundMailTransport,
  OutboundPayloadDto,
  PreSendValidationOptionsDto,
  SaveReplyDraftRequest,
  SendOutboundMailResponse,
  SubmitGithubPrReviewResponse,
  VerificationRunDto,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import {
  OutboundConfirmModal,
  type OutboundConfirmExecutionInput,
  type OutboundPreflightSnapshot,
} from "./OutboundConfirmModal";
import {
  GithubReviewHistory,
  MailDeliveryHistory,
} from "./OutboundHistorySection";
import { useMarginStore } from "../store/marginStore";
import { type ReplyTarget, useUiStore } from "../store/uiStore";
import {
  beginDraftDelete,
  cancelPendingDraftSave,
  clearQueueSnapshot,
  confirmDraftDeleted,
  enqueueDraftOperation,
  flushPendingDraftSave,
  getQueuedDraftState,
  getSuppressedMarginFingerprints,
  hasConsumedReplyTarget,
  isLatestDraftGeneration,
  markDraftSaved,
  markReplyTargetConsumed,
  recordDraftEdit,
  rollbackDraftDelete,
  scheduleDraftSave,
  suppressMarginDrafts,
  waitForDraftQueueIdle,
} from "../utils/draftQueue";
import {
  marginScopeKey,
  type MarginCommentDraft,
} from "../utils/marginLayout";
import {
  applyPrTargetedReply,
  buildMailingListQuoteBlock,
  composeMailingListBody,
  ensureReSubject,
  findDefaultMlRootMessage,
  mergeMissingMarginDraftsIntoQuoteBlock,
  migratePrInlineComments,
  splitPersistedMlSections,
  splitRecipientList,
  syncPrInlineComments,
  type PrCommentLocationNotice,
} from "../utils/replyComposer";

const EMPTY_MARGIN_DRAFTS: MarginCommentDraft[] = [];
const EMPTY_ID_LIST: string[] = [];
const EMPTY_MESSAGES: DiscussionMessageDto[] = [];
const EMPTY_BUILD_RUNS: VerificationRunDto[] = [];
const EMPTY_MAIL_DELIVERIES: OutboundMailDeliveryDto[] = [];
const AUTOSAVE_DELAY_MS = 350;

interface ReplyConfirmSession {
  mode: "send" | "resume";
  snapshotKey: string;
  payload: OutboundPayloadDto;
  originalPayload?: OutboundPayloadDto;
  options: PreSendValidationOptionsDto;
  preflight: OutboundPreflightSnapshot;
  previewText?: string | null;
  transport: OutboundMailTransport;
  resumeDeliveryId?: string;
}

function marginDraftSeenKey(draft: MarginCommentDraft): string {
  return `${draft.id}:${draft.updatedAt}:${draft.body}`;
}

function replyTargetTokenKey(target: ReplyTarget): string {
  return target.nonce !== undefined
    ? `nonce:${target.nonce}`
    : `floor:${target.floorId}`;
}

const REVIEW_DECISIONS: ReadonlyArray<{
  id: GithubReviewDecision;
  label: string;
}> = [
  { id: "comment", label: "Comment" },
  { id: "approve", label: "Approve" },
  { id: "request_changes", label: "Request changes" },
];

export interface ReplyTabProps {
  prAuthorLogin?: string;
  item: InboxItemSummaryDto;
  activeRevision: string;
  diff: ItemDiffResponse | null;
  discussion: ItemDiscussionResponse | null;
  buildRuns?: ReadonlyArray<VerificationRunDto>;
  replyTarget: ReplyTarget | null;
  onClearReplyTarget: () => void;
}

function formatLineLabel(c: DraftInlineCommentDto): string {
  const range =
    c.end_line !== undefined && c.end_line > c.start_line
      ? `${c.file_path}:${c.start_line}-${c.end_line}`
      : `${c.file_path}:${c.start_line}`;
  return `${range} (${c.diff_side === "RIGHT" ? tr("新侧") : tr("旧侧")})`;
}

function formatDryRunNotice(result: DraftDryRunResponse): string {
  const target = result.protocol === "github_pr" ? tr("GitHub 评论") : tr("邮件");
  const auditNote = tr("校验快照（audit_log #{0}）已写入 SQLite", result.dry_run_audit_id);
  if (!result.ok) {
    return tr("只读演练（Dry-Run）：发现 {0} 项错误、{1} 项警告；{2}，不会向外部发送任何{3}。", result.errors.length, result.warnings.length, auditNote, target);
  }
  if (result.warnings.length > 0) {
    return tr("只读演练（Dry-Run）：通过校验但有 {0} 项警告；{1}，不会向外部发送任何{2}。", result.warnings.length, auditNote, target);
  }
  return tr("只读演练（Dry-Run）：{0}，不会向外部发送任何{1}。", auditNote, target);
}

function findMessageById(
  messages: ReadonlyArray<DiscussionMessageDto>,
  messageId: string | undefined,
): DiscussionMessageDto | null {
  if (!messageId) {
    return null;
  }
  const clean = messageId.trim().replace(/^<|>$/g, "");
  return messages.find((m) => m.message_id === clean) ?? null;
}

export function ReplyTab({
  prAuthorLogin,
  item,
  activeRevision,
  diff,
  discussion,
  buildRuns: buildRunsProp,
  replyTarget,
  onClearReplyTarget,
}: ReplyTabProps) {
  const queryClient = useQueryClient();
  const authenticated = useUiStore((s) => s.authenticated);
  const isML = item.protocol === "mailing_list";
  const identity = useQuery({
    queryKey: queryKeys.githubAuth,
    queryFn: () => apiClient.getGithubAuthStatus(),
    enabled: authenticated && !isML && !!prAuthorLogin,
    retry: false,
    staleTime: 30_000,
  });
  const viewer = identity.data?.accounts.find((account) =>
    account.active && account.host === "github.com")?.username;
  const selfReview = !!prAuthorLogin && viewer?.toLowerCase() === prAuthorLogin.toLowerCase();
  const allMessages = discussion?.messages ?? EMPTY_MESSAGES;
  const rootMlMessage = useMemo(
    () => (isML ? findDefaultMlRootMessage(allMessages, activeRevision) : null),
    [activeRevision, allMessages, isML],
  );

  const infoQuery = useQuery({
    queryKey: queryKeys.info,
    queryFn: () => apiClient.getInfo(),
    enabled: isML && authenticated,
    retry: false,
    staleTime: 60_000,
  });

  const buildsQuery = useQuery({
    queryKey: queryKeys.itemBuilds(item.id),
    queryFn: () => apiClient.listItemBuilds(item.id),
    enabled: isML && authenticated && buildRunsProp === undefined,
    retry: false,
  });

  const mailDeliveriesQuery = useQuery({
    queryKey: queryKeys.outboundMailDeliveries(item.id),
    queryFn: () => apiClient.listItemOutboundMailDeliveries(item.id),
    enabled: isML && authenticated,
    retry: false,
  });

  const githubSubmissionsQuery = useQuery({
    queryKey: queryKeys.outboundGithubSubmissions(item.id),
    queryFn: () => apiClient.listItemGithubReviewSubmissions(item.id),
    enabled: !isML && authenticated,
    retry: false,
  });

  const buildRuns = buildRunsProp ?? buildsQuery.data?.runs ?? EMPTY_BUILD_RUNS;
  const verifiedPassingBuild = useMemo(
    () =>
      buildRuns.find(
        (run) =>
          run.status === "passed" &&
          run.tested_by_eligible === true &&
          run.revision === activeRevision,
      ) ?? null,
    [activeRevision, buildRuns],
  );
  const hasVerifiedBuild = verifiedPassingBuild !== null;

  const scope = marginScopeKey(item.id, activeRevision);
  const marginDrafts = useMarginStore(
    (s) => s.draftsByScope[scope] ?? EMPTY_MARGIN_DRAFTS,
  );
  const localDeletedIdList = useMarginStore(
    (s) => s.deletedDraftIdsByScope[scope] ?? EMPTY_ID_LIST,
  );
  const localDeletedIds = useMemo(
    () => new Set(localDeletedIdList),
    [localDeletedIdList],
  );
  const marginDraftsRef = useRef(marginDrafts);
  marginDraftsRef.current = marginDrafts;

  const draftQuery = useQuery({
    queryKey: queryKeys.itemDraft(item.id),
    queryFn: () => apiClient.getReplyDraft(item.id),
    retry: false,
  });

  const activeTarget =
    replyTarget && replyTarget.itemId === item.id ? replyTarget : null;

  const [draftRevision, setDraftRevision] = useState<string>(activeRevision);
  const [subject, setSubject] = useState(() =>
    ensureReSubject(rootMlMessage?.subject ?? item.title),
  );
  const [inReplyTo, setInReplyTo] = useState(
    () => rootMlMessage?.message_id ?? "",
  );
  const [toInput, setToInput] = useState(
    () => rootMlMessage?.author_address ?? item.author_email ?? "",
  );
  const [ccInput, setCcInput] = useState("");
  const [trimContext, setTrimContext] = useState(true);
  // Three independent ML sections so toggling `[...]` or editing closing note
  // never overwrites user-written prose.
  const [mlQuoteBlock, setMlQuoteBlock] = useState("");
  const [mlManualBody, setMlManualBody] = useState("");
  const mlDraftTranslation = useDraftTranslation(
    "mailing_list72_col",
    mlManualBody,
    setMlManualBody,
  );
  const [closingNote, setClosingNote] = useState("");
  const [prSummary, setPrSummary] = useState("");
  const [reviewDecision, setReviewDecision] =
    useState<GithubReviewDecision>("comment");
  const [includeReviewedBy, setIncludeReviewedBy] = useState(false);
  const [includeAckedBy, setIncludeAckedBy] = useState(false);
  const [includeTestedBy, setIncludeTestedBy] = useState(false);
  const [trailerIdentity, setTrailerIdentity] = useState("");
  const [prInlineComments, setPrInlineComments] = useState<
    DraftInlineCommentDto[]
  >([]);
  const [removedInlineIds, setRemovedInlineIds] = useState<Set<string>>(
    () => new Set(),
  );
  // Mirrors `removedInlineIds` synchronously so an explicit targeted reply
  // un-dismissing an ID and inserting `@mention` is immediately visible to
  // `syncPrInlineComments` in the same commit cycle.
  const removedInlineIdsRef = useRef<Set<string>>(new Set());
  const [editedInlineIds, setEditedInlineIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [uncertainLocations, setUncertainLocations] = useState<
    Record<string, PrCommentLocationNotice>
  >({});
  const [relocatedLocations, setRelocatedLocations] = useState<
    Record<string, PrCommentLocationNotice>
  >({});

  const [hydrated, setHydrated] = useState(false);
  const [queueSettled, setQueueSettled] = useState(() => {
    const q = getQueuedDraftState(item.id);
    return !q.hasPending && q.inFlightCount === 0;
  });
  const [saveState, setSaveState] = useState<
    "idle" | "dirty" | "saving" | "saved" | "error"
  >("idle");
  const [saveError, setSaveError] = useState<string | null>(null);
  const [dryRunState, setDryRunState] = useState<{
    snapshotKey: string;
    result: DraftDryRunResponse;
  } | null>(null);
  const [confirmSession, setConfirmSession] =
    useState<ReplyConfirmSession | null>(null);
  const [sendPreflightLoading, setSendPreflightLoading] = useState(false);
  const [resumingDeliveryId, setResumingDeliveryId] = useState<string | null>(
    null,
  );
  const [lastMailOutcome, setLastMailOutcome] =
    useState<SendOutboundMailResponse | null>(null);
  const [lastGithubOutcome, setLastGithubOutcome] =
    useState<SubmitGithubPrReviewResponse | null>(null);
  const [staleHeadBanner, setStaleHeadBanner] = useState<string | null>(null);

  const skipNextAutosaveRef = useRef(true);
  const mlHeadersTouchedRef = useRef(false);
  const mlQuoteTouchedRef = useRef(false);
  const trailerIdentityTouchedRef = useRef(false);
  const seenMarginDraftKeysRef = useRef<Set<string>>(new Set());
  const dryRunReqIdRef = useRef(0);
  const confirmReqIdRef = useRef(0);
  const latestPayloadRef = useRef<SaveReplyDraftRequest | null>(null);
  const isDirtyRef = useRef(false);
  const hydratedRef = useRef(false);
  const useQueueSnapshotOnHydrateRef = useRef<boolean | null>(null);
  if (useQueueSnapshotOnHydrateRef.current === null) {
    const q = getQueuedDraftState(item.id);
    useQueueSnapshotOnHydrateRef.current =
      q.hasPending || q.inFlightCount > 0 || q.hasUncommittedEdit || q.deleteInFlight;
  }
  const isStaleDraft = hydrated && draftRevision !== activeRevision;
  const uncertainCount = Object.keys(uncertainLocations).length;
  const invalidDecision = reviewDecision !== "comment" && (selfReview || identity.isLoading);
  const hasUncertainPrLocations = !isML && uncertainCount > 0;

  const oldDiffQuery = useQuery({
    queryKey: queryKeys.itemDiff(item.id, draftRevision),
    queryFn: () => apiClient.getItemDiff(item.id, draftRevision),
    enabled:
      isStaleDraft &&
      !isML &&
      draftRevision.length > 0 &&
      draftRevision !== activeRevision,
    retry: false,
  });

  // If a previous mount left a pending or in-flight write for this item, wait
  // for the serialized queue to settle before deciding how to hydrate so a
  // stale GET response can never overwrite freshly edited text.
  useEffect(() => {
    const q = getQueuedDraftState(item.id);
    if (!q.hasPending && q.inFlightCount === 0) {
      setQueueSettled(true);
      return;
    }
    let cancelled = false;
    setQueueSettled(false);
    void waitForDraftQueueIdle(item.id).then(() => {
      if (!cancelled) {
        setQueueSettled(true);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [item.id]);

  // Helper that populates local editor state from either a SQLite draft or an
  // uncommitted/just-flushed in-memory queue snapshot.
  const applyHydratedDraft = useCallback(
    (saved: SaveReplyDraftRequest, hasServerDraft: boolean) => {
      setDraftRevision(saved.target_revision ?? activeRevision);
      if (isML) {
        const rootFallback = findDefaultMlRootMessage(
          allMessages,
          saved.target_revision ?? activeRevision,
        );
        setSubject(
          saved.subject ?? ensureReSubject(rootFallback?.subject ?? item.title),
        );
        setInReplyTo(
          saved.target_message_id ?? rootFallback?.message_id ?? "",
        );
        setToInput(
          saved.to.length > 0
            ? saved.to.join(", ")
            : saved.reply_to_addr ??
                rootFallback?.author_address ??
                item.author_email ??
                "",
        );
        setCcInput(saved.cc.join(", "));
        setTrimContext(saved.trim_context);
        // Restore structured 3-section ML boundaries reversibly when present;
        // fall back cleanly for legacy SQLite rows without duplicating quotes.
        const isTargetedSaved = Boolean(
          saved.target_message_id &&
            rootFallback?.message_id &&
            saved.target_message_id !== rootFallback.message_id,
        );
        if (
          saved.quote_block !== undefined ||
          saved.manual_body !== undefined ||
          saved.closing_note !== undefined
        ) {
          const restoredQuote = saved.quote_block ?? "";
          const mergedQuote =
            saved.quote_block !== undefined && marginDrafts.length > 0
              ? mergeMissingMarginDraftsIntoQuoteBlock({
                  existingQuoteBlock: restoredQuote,
                  diff,
                  marginDrafts,
                  isTargetedReply: isTargetedSaved,
                })
              : restoredQuote;
          setMlQuoteBlock(mergedQuote);
          setMlManualBody(saved.manual_body ?? "");
          setClosingNote(saved.closing_note ?? "");
          mlQuoteTouchedRef.current = saved.quote_block !== undefined;
        } else {
          const sections = splitPersistedMlSections(saved.body_text);
          setMlManualBody(sections.manualBody);
          setClosingNote(sections.closingNote);
          setMlQuoteBlock("");
        }
        seenMarginDraftKeysRef.current = new Set(
          marginDrafts.map(marginDraftSeenKey),
        );
        mlHeadersTouchedRef.current = Boolean(saved.target_message_id);
        setIncludeReviewedBy(
          saved.trailers.some((t) => t.key.toLowerCase() === "reviewed-by"),
        );
        setIncludeAckedBy(
          saved.trailers.some((t) => t.key.toLowerCase() === "acked-by"),
        );
        setIncludeTestedBy(
          saved.trailers.some((t) => t.key.toLowerCase() === "tested-by"),
        );
        const firstTrailer = saved.trailers.find(
          (t) =>
            t.key.toLowerCase() === "reviewed-by" ||
            t.key.toLowerCase() === "acked-by" ||
            t.key.toLowerCase() === "tested-by",
        );
        if (firstTrailer?.value) {
          trailerIdentityTouchedRef.current = true;
          setTrailerIdentity(firstTrailer.value);
        }
      } else {
        setReviewDecision(saved.review_decision ?? "comment");
        setPrSummary(saved.body_text);
        const comments = saved.inline_comments.map((c, idx) => ({
          ...c,
          id: c.id ?? `saved-pr-${idx}`,
        }));
        const restoredRemoved = new Set(saved.dismissed_inline_ids);
        const restoredEdited = new Set(
          comments
            .filter((c) => c.user_edited === true && typeof c.id === "string")
            .map((c) => c.id!),
        );
        removedInlineIdsRef.current = restoredRemoved;
        setRemovedInlineIds(restoredRemoved);
        setEditedInlineIds(restoredEdited);
        setPrInlineComments(
          syncPrInlineComments({
            current: comments,
            marginDrafts,
            removedIds: restoredRemoved,
            editedIds: restoredEdited,
            localDeletedIds,
            suppressedFingerprints: getSuppressedMarginFingerprints(item.id),
          }),
        );
      }
      setSaveState(hasServerDraft ? "saved" : "dirty");
    },
    [
      activeRevision,
      allMessages,
      diff,
      isML,
      item.author_email,
      item.id,
      item.title,
      localDeletedIds,
      marginDrafts,
    ],
  );

  // Hydrate strictly once after queue settles AND `GET /draft` succeeds
  // (never treating a failed GET or failed DELETE as empty).
  useEffect(() => {
    if (hydrated || !queueSettled) {
      return;
    }
    const q = getQueuedDraftState(item.id);
    if (q.lastDeleteError) {
      setSaveError(q.lastDeleteError);
    }
    if (
      useQueueSnapshotOnHydrateRef.current &&
      !q.latestCleared &&
      q.latestSnapshot
    ) {
      applyHydratedDraft(q.latestSnapshot, !q.hasUncommittedEdit);
      isDirtyRef.current = q.hasUncommittedEdit;
      skipNextAutosaveRef.current = true;
      hydratedRef.current = true;
      setHydrated(true);
      return;
    }
    if (!draftQuery.isSuccess || draftQuery.isFetching) {
      return;
    }
    const saved =
      useQueueSnapshotOnHydrateRef.current && q.latestCleared
        ? undefined
        : draftQuery.data.draft;
    const unconsumedTarget =
      activeTarget &&
      !hasConsumedReplyTarget(item.id, replyTargetTokenKey(activeTarget))
        ? activeTarget
        : null;
    if (saved) {
      if (!useQueueSnapshotOnHydrateRef.current) {
        clearQueueSnapshot(item.id);
      }
      applyHydratedDraft(saved, true);
    } else if (isML) {
      setDraftRevision(activeRevision);
      const targetMsg = unconsumedTarget
        ? findMessageById(allMessages, unconsumedTarget.targetMessageId)
        : rootMlMessage;
      setSubject(
        ensureReSubject(
          unconsumedTarget?.subject ?? targetMsg?.subject ?? item.title,
        ),
      );
      setInReplyTo(
        unconsumedTarget?.targetMessageId ?? targetMsg?.message_id ?? "",
      );
      setToInput(
        unconsumedTarget?.replyToAddress ??
          targetMsg?.author_address ??
          item.author_email ??
          "",
      );
      if (
        unconsumedTarget &&
        item.author_email &&
        item.author_email !== unconsumedTarget.replyToAddress
      ) {
        setCcInput(item.author_email);
      }
      setMlQuoteBlock(
        buildMailingListQuoteBlock({
          diff,
          marginDrafts,
          trimContext: true,
          targetMessage: targetMsg,
        }),
      );
      seenMarginDraftKeysRef.current = new Set(
        marginDrafts.map(marginDraftSeenKey),
      );
    } else {
      setDraftRevision(activeRevision);
      setPrInlineComments(
        syncPrInlineComments({
          current: [],
          marginDrafts,
          removedIds: new Set(),
          editedIds: new Set(),
          localDeletedIds,
          suppressedFingerprints: getSuppressedMarginFingerprints(item.id),
        }),
      );
    }
    skipNextAutosaveRef.current = true;
    hydratedRef.current = true;
    setHydrated(true);
  }, [
    activeRevision,
    activeTarget,
    allMessages,
    applyHydratedDraft,
    diff,
    draftQuery.data,
    draftQuery.isFetching,
    draftQuery.isSuccess,
    hydrated,
    isML,
    item.author_email,
    item.id,
    item.title,
    localDeletedIds,
    marginDrafts,
    queueSettled,
    rootMlMessage,
  ]);

  // When `GET /draft` resolves with no saved draft before `discussion` or `diff`
  // finish loading, backfill the true ML cover/root headers and initial quote
  // block once they arrive without creating a spurious SQLite draft write.
  useEffect(() => {
    if (!hydrated || !isML || activeTarget || isStaleDraft) {
      return;
    }
    if (draftQuery.data?.draft) {
      return;
    }
    let changed = false;
    if (!mlHeadersTouchedRef.current && rootMlMessage && !inReplyTo) {
      setInReplyTo(rootMlMessage.message_id ?? "");
      setToInput(rootMlMessage.author_address ?? item.author_email ?? "");
      setSubject(ensureReSubject(rootMlMessage.subject ?? item.title));
      changed = true;
    }
    if (
      !mlQuoteTouchedRef.current &&
      !mlQuoteBlock &&
      (diff || rootMlMessage)
    ) {
      const nextQuote = buildMailingListQuoteBlock({
        diff,
        marginDrafts,
        trimContext,
        targetMessage: rootMlMessage,
      });
      if (nextQuote) {
        setMlQuoteBlock(nextQuote);
        changed = true;
      }
    }
    if (changed && !isDirtyRef.current) {
      skipNextAutosaveRef.current = true;
    }
  }, [
    activeTarget,
    diff,
    draftQuery.data?.draft,
    hydrated,
    inReplyTo,
    isML,
    isStaleDraft,
    item.author_email,
    item.title,
    marginDrafts,
    mlQuoteBlock,
    rootMlMessage,
    trimContext,
  ]);

  // Apply explicit targeted reply handoff from Discussion or Margin cards
  // strictly once per `replyTarget` token (persisted at module level so tab
  // switches / remounts NEVER replay an old target or resurrect dismissed items).
  useEffect(() => {
    if (!hydrated || !activeTarget) {
      return;
    }
    const targetKey = replyTargetTokenKey(activeTarget);
    if (hasConsumedReplyTarget(item.id, targetKey)) {
      return;
    }
    markReplyTargetConsumed(item.id, targetKey);

    if (isML) {
      mlHeadersTouchedRef.current = true;
      mlQuoteTouchedRef.current = true;
      const targetMsg = findMessageById(allMessages, activeTarget.targetMessageId);
      if (activeTarget.targetMessageId) {
        setInReplyTo(activeTarget.targetMessageId);
      }
      if (activeTarget.replyToAddress) {
        setToInput(activeTarget.replyToAddress);
      }
      if (activeTarget.subject) {
        setSubject(ensureReSubject(activeTarget.subject));
      }
      if (
        item.author_email &&
        item.author_email !== activeTarget.replyToAddress
      ) {
        setCcInput((prev) => {
          const existing = splitRecipientList(prev);
          return existing.includes(item.author_email!)
            ? prev
            : [...existing, item.author_email!].join(", ");
        });
      }
      setMlQuoteBlock(
        buildMailingListQuoteBlock({
          diff,
          marginDrafts,
          trimContext,
          targetMessage: targetMsg,
        }),
      );
      seenMarginDraftKeysRef.current = new Set(
        marginDrafts.map(marginDraftSeenKey),
      );
    } else if (
      activeTarget.authorLogin &&
      activeTarget.filePath &&
      activeTarget.startLine !== undefined
    ) {
      const targetResult = applyPrTargetedReply(prInlineComments, {
        authorLogin: activeTarget.authorLogin,
        threadId: activeTarget.threadId,
        filePath: activeTarget.filePath,
        side: activeTarget.side ?? "new",
        startLine: activeTarget.startLine,
        endLine: activeTarget.endLine,
      });
      setPrInlineComments(targetResult.comments);
      setEditedInlineIds((prev) => new Set(prev).add(targetResult.editedId));
      if (targetResult.unremovedId) {
        const restoreId = targetResult.unremovedId;
        if (removedInlineIdsRef.current.has(restoreId)) {
          const nextRemoved = new Set(removedInlineIdsRef.current);
          nextRemoved.delete(restoreId);
          removedInlineIdsRef.current = nextRemoved;
          setRemovedInlineIds(nextRemoved);
        }
      }
    }
  }, [
    activeTarget,
    allMessages,
    diff,
    hydrated,
    isML,
    item.author_email,
    item.id,
    marginDrafts,
    prInlineComments,
    trimContext,
  ]);

  // Populate trailer identity from local daemon git config once available
  // without overwriting user input or restored draft trailers.
  useEffect(() => {
    if (!isML || trailerIdentityTouchedRef.current || trailerIdentity.trim()) {
      return;
    }
    const resolved = infoQuery.data?.git_identity?.trim();
    if (!resolved) {
      return;
    }
    trailerIdentityTouchedRef.current = true;
    setTrailerIdentity(resolved);
    if (!isDirtyRef.current) {
      skipNextAutosaveRef.current = true;
    }
  }, [infoQuery.data?.git_identity, isML, trailerIdentity]);

  // Merge newly added Changes margin drafts into an already-restored ML quote
  // block without clobbering existing inline edits or targeted participant quotes.
  useEffect(() => {
    if (!hydrated || !isML || isStaleDraft || marginDrafts.length === 0) {
      return;
    }
    const newDrafts = marginDrafts.filter(
      (d) => !seenMarginDraftKeysRef.current.has(marginDraftSeenKey(d)),
    );
    if (newDrafts.length === 0) {
      return;
    }
    for (const d of newDrafts) {
      seenMarginDraftKeysRef.current.add(marginDraftSeenKey(d));
    }
    const isTargetedReply = Boolean(
      (inReplyTo && rootMlMessage && inReplyTo !== rootMlMessage.message_id) ||
        activeTarget?.targetMessageId,
    );
    setMlQuoteBlock((prev) =>
      mergeMissingMarginDraftsIntoQuoteBlock({
        existingQuoteBlock: prev,
        diff,
        marginDrafts: newDrafts,
        isTargetedReply,
      }),
    );
  }, [
    activeTarget?.targetMessageId,
    diff,
    hydrated,
    inReplyTo,
    isML,
    isStaleDraft,
    marginDrafts,
    rootMlMessage,
  ]);

  // Incrementally sync PR inline comments when M1.6c marginDrafts or local
  // DiffTab deletion tombstones change (preserving remote SQLite drafts when
  // localStorage is empty, and honoring post-DELETE suppression).
  useEffect(() => {
    if (!hydrated || isML || isStaleDraft) {
      return;
    }
    setPrInlineComments((prev) => {
      const next = syncPrInlineComments({
        current: prev,
        marginDrafts,
        removedIds: removedInlineIdsRef.current,
        editedIds: editedInlineIds,
        localDeletedIds,
        suppressedFingerprints: getSuppressedMarginFingerprints(item.id),
      });
      return JSON.stringify(next) === JSON.stringify(prev) ? prev : next;
    });
  }, [
    editedInlineIds,
    hydrated,
    isML,
    isStaleDraft,
    item.id,
    localDeletedIds,
    marginDrafts,
    removedInlineIds,
  ]);

  const activeTrailers = useMemo<MailTrailer[]>(() => {
    if (!isML) {
      return [];
    }
    const id = trailerIdentity.trim();
    if (!id) {
      return [];
    }
    const list: MailTrailer[] = [];
    if (includeReviewedBy) {
      list.push({ key: "Reviewed-by", value: id });
    }
    if (includeAckedBy) {
      list.push({ key: "Acked-by", value: id });
    }
    if (includeTestedBy && hasVerifiedBuild) {
      list.push({ key: "Tested-by", value: id });
    }
    return list;
  }, [
    hasVerifiedBuild,
    includeAckedBy,
    includeReviewedBy,
    includeTestedBy,
    isML,
    trailerIdentity,
  ]);

  const anyTrailerChecked =
    includeReviewedBy || includeAckedBy || includeTestedBy;
  const missingTrailerIdentity = anyTrailerChecked && !trailerIdentity.trim();

  const composedMlBody = useMemo(() => {
    if (!isML) {
      return "";
    }
    return composeMailingListBody({
      quoteBlock: mlQuoteBlock,
      manualBody: mlManualBody,
      closingNote,
    });
  }, [closingNote, isML, mlManualBody, mlQuoteBlock]);

  const dismissedInlineIdList = useMemo(
    () => Array.from(removedInlineIds).sort(),
    [removedInlineIds],
  );

  const payload = useMemo<SaveReplyDraftRequest>(() => {
    if (isML) {
      const to = splitRecipientList(toInput);
      const cc = splitRecipientList(ccInput);
      return {
        target_revision: draftRevision,
        target_message_id: inReplyTo.trim() || undefined,
        reply_to_addr: to[0],
        subject: ensureReSubject(subject) || undefined,
        to,
        cc,
        body_text: composedMlBody,
        quote_block: mlQuoteBlock,
        manual_body: mlManualBody,
        closing_note: closingNote,
        inline_comments: [],
        dismissed_inline_ids: [],
        trim_context: trimContext,
        trailers: activeTrailers,
      };
    }
    return {
      target_revision: draftRevision,
      to: [],
      cc: [],
      review_decision: reviewDecision,
      body_text: prSummary,
      inline_comments: prInlineComments,
      dismissed_inline_ids: dismissedInlineIdList,
      trim_context: false,
      trailers: [],
    };
  }, [
    activeTrailers,
    ccInput,
    closingNote,
    composedMlBody,
    dismissedInlineIdList,
    draftRevision,
    inReplyTo,
    isML,
    mlManualBody,
    mlQuoteBlock,
    prInlineComments,
    prSummary,
    reviewDecision,
    subject,
    toInput,
    trimContext,
  ]);

  const snapshotKey = useMemo(() => JSON.stringify(payload), [payload]);
  latestPayloadRef.current = payload;

  // Gate 3: any edit to the draft/headers/decision/trailers immediately
  // invalidates any open send confirmation so a stale preflight or token can
  // never be used for modified content.
  useEffect(() => {
    setConfirmSession((prev) => {
      if (!prev || prev.mode !== "send") {
        return prev;
      }
      return prev.snapshotKey === snapshotKey ? prev : null;
    });
  }, [snapshotKey]);

  const currentValidationOptions = useMemo<PreSendValidationOptionsDto>(
    () => ({
      allow_human_signed_off_by: false,
      allow_human_tested_by: includeTestedBy,
    }),
    [includeTestedBy],
  );

  // Execute a serialized PUT snapshot for `item.id` at an ALREADY assigned
  // `gen` so an older in-flight PUT resolving during a debounce window never
  // clears `dirty` or drops pending edits.
  const executeSerializedSave = useCallback(
    (snapshot: SaveReplyDraftRequest, gen: number) => {
      setSaveState("saving");
      setSaveError(null);
      void enqueueDraftOperation(item.id, async () => {
        try {
          const resp = await apiClient.saveReplyDraft(item.id, snapshot);
          if (!isLatestDraftGeneration(item.id, gen)) {
            return;
          }
          markDraftSaved(item.id, gen);
          isDirtyRef.current = false;
          setSaveState("saved");
          queryClient.setQueryData(queryKeys.itemDraft(item.id), {
            draft: resp.draft,
          });
        } catch (err) {
          if (!isLatestDraftGeneration(item.id, gen)) {
            return;
          }
          setSaveState("error");
          setSaveError(err instanceof Error ? err.message : tr("草稿保存失败"));
        }
      });
    },
    [item.id, queryClient],
  );

  // Debounced auto-save (immediately bumps generation on every edit before the
  // 350ms timer fires; never auto-saves stale drafts or when GET failed).
  useEffect(() => {
    if (!hydrated || draftQuery.isError || isStaleDraft) {
      return;
    }
    if (skipNextAutosaveRef.current) {
      skipNextAutosaveRef.current = false;
      return;
    }
    const snapshot = payload;
    const gen = recordDraftEdit(item.id, snapshot);
    isDirtyRef.current = true;
    setSaveState("dirty");
    scheduleDraftSave(item.id, AUTOSAVE_DELAY_MS, () => {
      executeSerializedSave(snapshot, gen);
    });
  }, [
    draftQuery.isError,
    executeSerializedSave,
    hydrated,
    isStaleDraft,
    item.id,
    payload,
  ]);

  // Flush any pending debounced save immediately on unmount / item switch so
  // the last keystroke within 350ms is never lost.
  useEffect(() => {
    const capturedItemId = item.id;
    return () => {
      if (hydratedRef.current) {
        flushPendingDraftSave(capturedItemId);
      }
    };
  }, [item.id]);

  const handleResetToTopLevel = () => {
    onClearReplyTarget();
    if (isML) {
      mlHeadersTouchedRef.current = false;
      mlQuoteTouchedRef.current = false;
      const rootMsg = findDefaultMlRootMessage(allMessages, draftRevision);
      setInReplyTo(rootMsg?.message_id ?? "");
      setToInput(rootMsg?.author_address ?? item.author_email ?? "");
      setCcInput("");
      setSubject(ensureReSubject(rootMsg?.subject ?? item.title));
      setMlQuoteBlock(
        buildMailingListQuoteBlock({
          diff,
          marginDrafts,
          trimContext,
          targetMessage: rootMsg,
        }),
      );
    }
  };

  const handleRegenerateQuote = (nextTrim = trimContext) => {
    mlQuoteTouchedRef.current = true;
    const targetMsg = inReplyTo
      ? findMessageById(allMessages, inReplyTo)
      : rootMlMessage;
    setMlQuoteBlock(
      buildMailingListQuoteBlock({
        diff,
        marginDrafts,
        trimContext: nextTrim,
        targetMessage: targetMsg,
      }),
    );
  };

  const handleMigrateStaleDraft = () => {
    setDraftRevision(activeRevision);
    if (isML) {
      onClearReplyTarget();
      mlHeadersTouchedRef.current = false;
      mlQuoteTouchedRef.current = false;
      const nextRoot = findDefaultMlRootMessage(allMessages, activeRevision);
      setInReplyTo(nextRoot?.message_id ?? "");
      setToInput(nextRoot?.author_address ?? item.author_email ?? "");
      setSubject(ensureReSubject(nextRoot?.subject ?? item.title));
      setMlQuoteBlock(
        buildMailingListQuoteBlock({
          diff,
          marginDrafts,
          trimContext,
          targetMessage: nextRoot,
        }),
      );
    } else {
      const oldMarginDrafts =
        useMarginStore.getState().draftsByScope[
          marginScopeKey(item.id, draftRevision)
        ] ?? [];
      const migration = migratePrInlineComments({
        comments: prInlineComments,
        newDiff: diff,
        oldDiff:
          oldDiffQuery.data?.revision === draftRevision
            ? oldDiffQuery.data
            : null,
        oldRevision: draftRevision,
        localMarginDrafts: oldMarginDrafts,
      });
      setPrInlineComments(migration.comments);
      setUncertainLocations(migration.uncertainById);
      setRelocatedLocations(migration.relocatedById);
      // Reset Approve / Request changes back to Comment when migrating to a new HEAD.
      setReviewDecision("comment");
    }
    setDryRunState(null);
    setConfirmSession(null);
    setStaleHeadBanner(null);
    skipNextAutosaveRef.current = false;
  };

  const handleDeleteDraft = () => {
    cancelPendingDraftSave(item.id);
    isDirtyRef.current = false;
    const gen = beginDraftDelete(item.id, payload);
    const marginSnapshot = marginDraftsRef.current;
    dryRunReqIdRef.current += 1;
    confirmReqIdRef.current += 1;
    setDryRunState(null);
    setConfirmSession(null);
    setSaveError(null);
    void enqueueDraftOperation(item.id, async () => {
      try {
        await apiClient.deleteReplyDraft(item.id);
        if (!confirmDraftDeleted(item.id, gen)) {
          return;
        }
        if (!isML) {
          suppressMarginDrafts(item.id, marginSnapshot);
        }
        queryClient.setQueryData(queryKeys.itemDraft(item.id), {
          draft: undefined,
        });
        setDraftRevision(activeRevision);
        mlHeadersTouchedRef.current = true;
        mlQuoteTouchedRef.current = true;
        setMlManualBody("");
        setClosingNote("");
        setMlQuoteBlock("");
        setPrSummary("");
        setPrInlineComments([]);
        removedInlineIdsRef.current = new Set();
        setRemovedInlineIds(new Set());
        setEditedInlineIds(new Set());
        setUncertainLocations({});
        setRelocatedLocations({});
        setIncludeReviewedBy(false);
        setIncludeAckedBy(false);
        setIncludeTestedBy(false);
        seenMarginDraftKeysRef.current = new Set(
          marginSnapshot.map(marginDraftSeenKey),
        );
        setReviewDecision("comment");
        setSaveState("idle");
        skipNextAutosaveRef.current = true;
      } catch (err) {
        const msg = err instanceof Error ? err.message : tr("清空草稿失败");
        if (!rollbackDraftDelete(item.id, gen, msg)) {
          return;
        }
        setSaveState("error");
        setSaveError(msg);
      }
    });
  };

  const handleRunDryRun = () => {
    if (invalidDecision || isStaleDraft || draftQuery.isError || hasUncertainPrLocations) {
      return;
    }
    cancelPendingDraftSave(item.id);
    isDirtyRef.current = false;
    const snapshot = payload;
    const keyAtStart = snapshotKey;
    const gen = recordDraftEdit(item.id, snapshot);
    const reqId = dryRunReqIdRef.current + 1;
    dryRunReqIdRef.current = reqId;
    setSaveState("saving");
    setSaveError(null);

    void enqueueDraftOperation(item.id, async () => {
      try {
        const saved = await apiClient.saveReplyDraft(item.id, snapshot);
        if (isLatestDraftGeneration(item.id, gen)) {
          markDraftSaved(item.id, gen);
          setSaveState("saved");
          queryClient.setQueryData(queryKeys.itemDraft(item.id), {
            draft: saved.draft,
          });
        }
        const dr = await apiClient.dryRunReplyDraft(item.id, {
          options: {
            allow_human_signed_off_by: false,
            allow_human_tested_by: includeTestedBy,
          },
          draft: snapshot,
        });
        if (dryRunReqIdRef.current !== reqId) {
          return;
        }
        setDryRunState({ snapshotKey: keyAtStart, result: dr });
      } catch (err) {
        if (dryRunReqIdRef.current !== reqId) {
          return;
        }
        setSaveState("error");
        setSaveError(err instanceof Error ? err.message : tr("Dry-run 校验失败"));
      }
    });
  };

  const handleOpenSendConfirm = () => {
    if (
      isStaleDraft ||
      draftQuery.isError ||
      invalidDecision || hasUncertainPrLocations ||
      sendPreflightLoading
    ) {
      return;
    }
    cancelPendingDraftSave(item.id);
    isDirtyRef.current = false;
    const snapshot = payload;
    const keyAtStart = snapshotKey;
    const optionsAtStart = currentValidationOptions;
    const gen = recordDraftEdit(item.id, snapshot);
    const reqId = confirmReqIdRef.current + 1;
    confirmReqIdRef.current = reqId;
    setSendPreflightLoading(true);
    setSaveState("saving");
    setSaveError(null);
    setStaleHeadBanner(null);

    void enqueueDraftOperation(item.id, async () => {
      try {
        const saved = await apiClient.saveReplyDraft(item.id, snapshot);
        if (isLatestDraftGeneration(item.id, gen)) {
          markDraftSaved(item.id, gen);
          setSaveState("saved");
          queryClient.setQueryData(queryKeys.itemDraft(item.id), {
            draft: saved.draft,
          });
        }
        const dr = await apiClient.dryRunReplyDraft(item.id, {
          options: optionsAtStart,
          draft: snapshot,
        });
        if (confirmReqIdRef.current !== reqId) {
          return;
        }
        setDryRunState({ snapshotKey: keyAtStart, result: dr });
        if (JSON.stringify(latestPayloadRef.current) !== keyAtStart) {
          setConfirmSession(null);
          return;
        }
        if (
          dr.payload.kind === "github_pr_review" &&
          /^[0-9a-f]{40}$/i.test(activeRevision) &&
          dr.payload.head_sha.toLowerCase() !== activeRevision.toLowerCase()
        ) {
          setStaleHeadBanner(
            tr("PR HEAD SHA 已变更：当前草稿针对 {0}，最新 HEAD 为 {1}。请先迁移并核对草稿后再提交。", dr.payload.head_sha.slice(0, 12), activeRevision.slice(0, 12)),
          );
          return;
        }
        setConfirmSession({
          mode: "send",
          snapshotKey: keyAtStart,
          payload: dr.payload,
          options: optionsAtStart,
          preflight: {
            ok: dr.ok,
            payload_sha256: dr.payload_sha256,
            dry_run_audit_id: dr.dry_run_audit_id,
            errors: dr.errors,
            warnings: dr.warnings,
          },
          previewText: dr.preview_text,
          transport: "git_send_email",
        });
      } catch (err) {
        if (confirmReqIdRef.current !== reqId) {
          return;
        }
        setSaveState("error");
        setSaveError(
          err instanceof Error ? err.message : tr("预检失败，无法进入发送确认"),
        );
      } finally {
        if (confirmReqIdRef.current === reqId) {
          setSendPreflightLoading(false);
        }
      }
    });
  };

  const handleOpenResumeConfirm = async (delivery: OutboundMailDeliveryDto) => {
    setResumingDeliveryId(delivery.id);
    setSaveError(null);
    const options: PreSendValidationOptionsDto = {
      allow_human_signed_off_by: false,
      allow_human_tested_by: includeTestedBy,
    };
    try {
      const res = await apiClient.resumeOutboundMailPreflight(delivery.id, {
        options,
      });
      setConfirmSession({
        mode: "resume",
        snapshotKey,
        payload: res.unsent_payload,
        originalPayload: res.original_payload,
        options,
        preflight: {
          ok: res.ok,
          payload_sha256: res.payload_sha256,
          dry_run_audit_id: res.dry_run_audit_id,
          errors: res.errors,
          warnings: res.warnings,
        },
        transport: res.transport,
        resumeDeliveryId: delivery.id,
      });
    } catch (err) {
      setSaveError(
        err instanceof Error ? err.message : tr("准备续发预检失败，请稍后重试"),
      );
    } finally {
      setResumingDeliveryId(null);
    }
  };

  const handleExecuteConfirmedOutbound = async ({
    approvalToken,
    transport,
  }: OutboundConfirmExecutionInput): Promise<void> => {
    const session = confirmSession;
    if (!session) {
      throw new Error(tr("确认会话已失效，请重新预检"));
    }

    if (session.mode === "resume") {
      if (!session.resumeDeliveryId || !session.originalPayload) {
        throw new Error(tr("缺少原始载荷或投递记录 ID，无法续发"));
      }
      try {
        const res = await apiClient.resumeOutboundMail(
          session.resumeDeliveryId,
          {
            approval_token: approvalToken,
            transport: session.transport,
            payload: session.originalPayload,
            options: session.options,
          },
        );
        setLastMailOutcome(res);
        setConfirmSession(null);
      } finally {
        void queryClient.invalidateQueries({
          queryKey: queryKeys.outboundMailDeliveries(item.id),
        });
      }
      return;
    }

    if (session.payload.kind === "github_pr_review") {
      try {
        const res = await apiClient.submitGithubPrReview({
          approval_token: approvalToken,
          payload: session.payload,
          options: session.options,
        });
        setLastGithubOutcome(res);
        if (res.submission.status === "submitted") {
          void queryClient.invalidateQueries({queryKey: queryKeys.agentSuggestions(item.id)});
          void refreshReview(queryClient,item).catch(() => setSaveError(tr("评审已发送，讨论同步失败，请刷新核对。")));
          const fresh = await apiClient.getReplyDraft(item.id).catch(() => null);
          if (fresh?.submitted_review_id && fresh.draft && session.snapshotKey === JSON.stringify(latestPayloadRef.current)) {
            cancelPendingDraftSave(item.id);
            clearQueueSnapshot(item.id);
            suppressMarginDrafts(item.id, marginDraftsRef.current);
            isDirtyRef.current = false;
            skipNextAutosaveRef.current = true;
            setDryRunState(null);
            queryClient.setQueryData(queryKeys.itemDraft(item.id), fresh);
            applyHydratedDraft(fresh.draft, true);
          }
        }
        if (!res.head_freshness.is_fresh) {
          setStaleHeadBanner(
            res.head_freshness.warning ??
              tr("PR HEAD SHA 已变更（提交目标 {0}）。请刷新并确认最新状态。", res.head_freshness.payload_head_sha.slice(0, 12)),
          );
        }
        setConfirmSession(null);
      } finally {
        void queryClient.invalidateQueries({
          queryKey: queryKeys.outboundGithubSubmissions(item.id),
        });
      }
      return;
    }

    try {
      const res = await apiClient.sendOutboundMail({
        approval_token: approvalToken,
        transport,
        payload: session.payload,
        options: session.options,
      });
      setLastMailOutcome(res);
      setConfirmSession(null);
    } finally {
      void queryClient.invalidateQueries({
        queryKey: queryKeys.outboundMailDeliveries(item.id),
      });
    }
  };

  const handleRecheckStaleHead = () => {
    setStaleHeadBanner(
      tr("检测到 PR HEAD SHA 已更新。正在刷新最新 PR 详情与 Diff，请确认行内评论位置并重新预检。"),
    );
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDetail(item.id),
    });
    void queryClient.invalidateQueries({
      queryKey: queryKeys.itemDiff(item.id),
    });
  };

  const handleUpdatePrInlineBody = (targetId: string, body: string) => {
    setPrInlineComments((prev) =>
      prev.map((c) =>
        c.id === targetId ? { ...c, body, user_edited: true } : c,
      ),
    );
    setEditedInlineIds((prev) => new Set(prev).add(targetId));
  };

  const handleDeletePrInlineComment = (targetId: string) => {
    const nextRemoved = new Set(removedInlineIdsRef.current);
    nextRemoved.add(targetId);
    removedInlineIdsRef.current = nextRemoved;
    setPrInlineComments((prev) => prev.filter((c) => c.id !== targetId));
    setRemovedInlineIds(nextRemoved);
    setUncertainLocations((prev) => {
      if (!(targetId in prev)) {
        return prev;
      }
      const next = { ...prev };
      delete next[targetId];
      return next;
    });
    setRelocatedLocations((prev) => {
      if (!(targetId in prev)) {
        return prev;
      }
      const next = { ...prev };
      delete next[targetId];
      return next;
    });
  };

  const handleConfirmPrInlineLocation = (targetId: string) => {
    setUncertainLocations((prev) => {
      if (!(targetId in prev)) {
        return prev;
      }
      const next = { ...prev };
      delete next[targetId];
      return next;
    });
  };

  const handleUpdatePrInlineLine = (targetId: string, startLine: number) => {
    if (!Number.isInteger(startLine) || startLine < 1) {
      return;
    }
    setPrInlineComments((prev) =>
      prev.map((c) => {
        if (c.id !== targetId) {
          return c;
        }
        const nextEnd =
          c.end_line !== undefined && c.end_line >= startLine
            ? c.end_line
            : undefined;
        return {
          ...c,
          start_line: startLine,
          end_line: nextEnd,
          user_edited: true,
        };
      }),
    );
    setEditedInlineIds((prev) => new Set(prev).add(targetId));
    setUncertainLocations((prev) => {
      if (!(targetId in prev)) {
        return prev;
      }
      const next = { ...prev };
      delete next[targetId];
      return next;
    });
    setRelocatedLocations((prev) => {
      if (!(targetId in prev)) {
        return prev;
      }
      const next = { ...prev };
      delete next[targetId];
      return next;
    });
  };

  // Strict freshness check: any edit to payload immediately hides stale Dry-Run badge.
  const visibleDryRun =
    dryRunState && dryRunState.snapshotKey === snapshotKey
      ? dryRunState.result
      : null;
  const visibleConfirmSession =
    confirmSession &&
    (confirmSession.mode === "resume" ||
      confirmSession.snapshotKey === snapshotKey)
      ? confirmSession
      : null;
  const mailDeliveries = mailDeliveriesQuery.data ?? EMPTY_MAIL_DELIVERIES;
  const githubSubmissions = githubSubmissionsQuery.data ?? [];
  const sentAndEmpty = Boolean(draftQuery.data?.submitted_review_id) &&
    !prSummary.trim() && !prInlineComments.length && reviewDecision === "comment";

  if (!queueSettled || (draftQuery.isLoading && !hydrated)) {
    return (
      <div className="px-5 py-10 text-center text-[12.5px] text-[#86868B]">
        {tr("正在加载草稿…")}
      </div>
    );
  }

  if (draftQuery.isError && !hydrated) {
    return (
      <section
        role="alert"
        className="w-full rounded-[12px] border border-[#CF222E]/25 bg-[#FFF3F2] p-5 space-y-3 text-[12.5px] text-[#7C1D24]"
      >
        <div className="flex items-center gap-2 font-semibold">
          <AlertTriangle className="w-4 h-4" />
          <span>{tr("读取已保存草稿失败，已阻止覆盖以保护历史记录")}</span>
        </div>
        <p>
          {draftQuery.error instanceof Error
            ? draftQuery.error.message
            : tr("未知网络或服务错误")}
        </p>
        <button
          type="button"
          className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-[7px] bg-white border border-[#CF222E]/30 text-[#7C1D24] font-medium hover:bg-[#FFF8F7] cursor-pointer"
          onClick={() => void draftQuery.refetch()}
        >
          <RefreshCw className="w-3.5 h-3.5" />
          {tr("重试")}
        </button>
      </section>
    );
  }

  return (
    <div className={isML ? "space-y-4" : "space-y-4 max-w-[1040px] mx-auto"}>
      {staleHeadBanner && (
        <div
          role="alert"
          className="w-full rounded-[10px] border border-[#FF9500]/40 bg-[#FFF8EB] px-4 py-3 flex flex-wrap items-center justify-between gap-3 text-[12.5px] text-[#8A4B00]"
        >
          <div className="flex items-start gap-2">
            <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
            <span>{staleHeadBanner}</span>
          </div>
          <button
            type="button"
            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-[6px] bg-white border border-[#FF9500]/35 text-[11.5px] font-medium text-[#8A4B00] hover:bg-[#FFFDF7] cursor-pointer shrink-0"
            onClick={handleRecheckStaleHead}
          >
            <RefreshCw className="w-3 h-3" />
            {tr("刷新 HEAD")}
          </button>
        </div>
      )}

      {isStaleDraft && (
        <div
          role="alert"
          className="w-full rounded-[10px] border border-[#FF9500]/35 bg-[#FFF8EB] px-4 py-3 flex flex-wrap items-center justify-between gap-3 text-[12.5px] text-[#8A4B00]"
        >
          <div className="flex items-center gap-2">
            <AlertTriangle className="w-4 h-4 shrink-0" />
            <span>
              {tr("草稿基于旧版本")} <code className="font-mono-code">{draftRevision}</code>{tr("，当前版本为")}{" "}
              <code className="font-mono-code">{activeRevision}</code>{tr("；已暂停自动覆盖。")}
            </span>
          </div>
          <button
            type="button"
            className="px-3 py-1 rounded-[6px] bg-[#1D1D1F] text-white text-[12px] font-medium hover:bg-[#0071E3] cursor-pointer shrink-0"
            onClick={handleMigrateStaleDraft}
          >
            {tr("迁移并重置审核决定")}
          </button>
        </div>
      )}

      {isML ? (
        <div className="w-full rounded-[12px] border border-black/[0.08] overflow-hidden bg-white shadow-[0_1px_3px_rgba(0,0,0,0.03)] grid grid-cols-1 lg:grid-cols-[minmax(0,1fr)_320px] xl:grid-cols-[minmax(0,1fr)_360px]">
          <div className="flex flex-col min-w-0">
            <div className="px-5 py-2.5 bg-[#FAFAFB] hairline-b flex flex-wrap items-center justify-between gap-2 text-[12px]">
              <span className="font-medium text-[#1D1D1F]">
                {tr("原位引述回信（72 列纯文本）")}
              </span>
              <div className="flex items-center gap-3">
                {activeTarget && (
                  <button
                    type="button"
                    className="text-[11.5px] text-[#0071E3] hover:underline cursor-pointer"
                    onClick={handleResetToTopLevel}
                  >
                    {tr("重置为顶层回复")}
                  </button>
                )}
                <button
                  type="button"
                  className="inline-flex items-center gap-1 text-[11px] text-[#0071E3] hover:underline cursor-pointer"
                  onClick={() => handleRegenerateQuote()}
                >
                  <RotateCcw className="w-3 h-3" />
                  {tr("重新生成引用")}
                </button>
                <label className="flex items-center gap-1.5 text-[#6E6E73] cursor-pointer select-none">
                  <input
                    type="checkbox"
                    checked={trimContext}
                    aria-label={tr("裁剪无关上下文")}
                    className="rounded border-black/20 accent-[#0071E3]"
                    onChange={(e) => {
                      const checked = e.target.checked;
                      setTrimContext(checked);
                      handleRegenerateQuote(checked);
                    }}
                  />
                  <span>{tr("裁剪无关上下文 [...]")}</span>
                </label>
              </div>
            </div>

            <div className="px-5 py-3 border-b border-black/[0.05] space-y-1.5 bg-[#FAFAFB]/50">
              <label
                htmlFor="ml-quote-block"
                className="text-[11px] font-medium text-[#6E6E73]"
              >
                {tr("原位引述区（可直接在 > 引用行下编辑）")}
              </label>
              <textarea
                id="ml-quote-block"
                aria-label={tr("引用区（可直接编辑）")}
                value={mlQuoteBlock}
                onChange={(e) => {
                  mlQuoteTouchedRef.current = true;
                  setMlQuoteBlock(e.target.value);
                }}
                spellCheck={false}
                rows={Math.min(14, Math.max(4, mlQuoteBlock.split("\n").length + 1))}
                placeholder={tr("> diff --git / 参与者引用内容（可在此直接删除无关行或原位回复）…")}
                className="mail-preview w-full rounded-[8px] border border-black/[0.07] bg-white px-3 py-2 font-mono-code text-code text-[#4E5969] leading-[1.65] outline-none focus:border-[#0071E3] resize-y"
              />
            </div>

            <div className="px-5 py-2 border-b border-black/[0.05] flex items-center justify-between gap-2 bg-[#FAFAFB]/40">
              <span className="text-[11px] font-medium text-[#6E6E73]">
                {tr("回信正文")}
              </span>
              <button
                type="button"
                aria-label={tr("译为英文 (72列)")}
                disabled={!mlManualBody.trim() || mlDraftTranslation.pending}
                onClick={mlDraftTranslation.translate}
                className="inline-flex items-center gap-1 rounded-[6px] px-2 py-0.5 text-[11.5px] font-medium text-[#545B65] hover:bg-black/[0.06] hover:text-[#0071E3] disabled:opacity-45 cursor-pointer"
              >
                {mlDraftTranslation.pending ? (
                  <LoaderCircle className="w-3 h-3 animate-spin" />
                ) : (
                  <Languages className="w-3 h-3" />
                )}
                <span>
                  {mlDraftTranslation.pending
                    ? tr("翻译中…")
                    : tr("译为英文 (72列)")}
                </span>
              </button>
            </div>
            <textarea
              aria-label={tr("Mailing List 72 列回信正文")}
              value={mlManualBody}
              onChange={(e) => setMlManualBody(e.target.value)}
              spellCheck={false}
              rows={8}
              placeholder={tr("输入你的回复正文（发送与 Dry-Run 时按 72 列软换行，不会因切换 [...] 裁剪而丢失）…")}
              className="mail-preview flex-1 w-full px-5 py-4 font-mono-code text-code text-[#1D1D1F] leading-[1.7] outline-none resize-y min-h-[180px]"
            />
            <DraftTranslationPanel state={mlDraftTranslation} monospace />

            <div className="px-5 py-3 hairline-t bg-[#FAFAFB]/70 space-y-1.5">
              <label
                htmlFor="ml-closing-note"
                className="text-[11.5px] font-medium text-[#6E6E73]"
              >
                {tr("可选结语（独立持久化，自动 72 列换行并附于末尾）")}
              </label>
              <textarea
                id="ml-closing-note"
                rows={2}
                value={closingNote}
                onChange={(e) => setClosingNote(e.target.value)}
                placeholder={tr("例如：Overall looks clean. Will verify on QEMU after feedback.")}
                className="w-full rounded-[8px] border border-black/[0.08] bg-white focus:border-[#0071E3] px-3 py-2 text-[12.5px] text-[#1D1D1F] outline-none resize-none"
              />
            </div>
          </div>

          <aside
            aria-label={tr("邮件头与校验面板")}
            className="bg-[#FAFAFB] border-t lg:border-t-0 lg:border-l border-black/[0.07] p-5 flex flex-col justify-between gap-5"
          >
            <div className="space-y-4">
              <div className="space-y-2">
                <div className="text-[11.5px] font-medium text-[#86868B]">
                  {tr("邮件头")}
                </div>
                <label className="block text-[11px] text-[#6E6E73]">
                  Subject
                  <input
                    aria-label="Subject"
                    type="text"
                    value={subject}
                    onChange={(e) => {
                      mlHeadersTouchedRef.current = true;
                      setSubject(e.target.value);
                    }}
                    className="mt-1 w-full rounded-[6px] border border-black/[0.1] bg-white px-2.5 py-1 font-mono-code text-[11.5px] text-[#1D1D1F] outline-none focus:border-[#0071E3]"
                  />
                </label>
                <label className="block text-[11px] text-[#6E6E73]">
                  In-Reply-To
                  <input
                    aria-label="In-Reply-To"
                    type="text"
                    value={inReplyTo}
                    onChange={(e) => {
                      mlHeadersTouchedRef.current = true;
                      setInReplyTo(e.target.value);
                    }}
                    placeholder="message-id@example.org"
                    className="mt-1 w-full rounded-[6px] border border-black/[0.1] bg-white px-2.5 py-1 font-mono-code text-[11.5px] text-[#1D1D1F] outline-none focus:border-[#0071E3]"
                  />
                </label>
                <label className="block text-[11px] text-[#6E6E73]">
                  To
                  <input
                    aria-label="To"
                    type="text"
                    value={toInput}
                    onChange={(e) => {
                      mlHeadersTouchedRef.current = true;
                      setToInput(e.target.value);
                    }}
                    placeholder="author@example.org"
                    className="mt-1 w-full rounded-[6px] border border-black/[0.1] bg-white px-2.5 py-1 font-mono-code text-[11.5px] text-[#1D1D1F] outline-none focus:border-[#0071E3]"
                  />
                </label>
                <label className="block text-[11px] text-[#6E6E73]">
                  Cc
                  <input
                    aria-label="Cc"
                    type="text"
                    value={ccInput}
                    onChange={(e) => {
                      mlHeadersTouchedRef.current = true;
                      setCcInput(e.target.value);
                    }}
                    placeholder="list@example.org"
                    className="mt-1 w-full rounded-[6px] border border-black/[0.1] bg-white px-2.5 py-1 font-mono-code text-[11.5px] text-[#1D1D1F] outline-none focus:border-[#0071E3]"
                  />
                </label>
              </div>

              <div className="space-y-2 pt-4 hairline-t">
                <div className="text-[11.5px] font-medium text-[#86868B]">
                  Trailers（Gate 2）
                </div>
                <input
                  aria-label={tr("Trailer 署名")}
                  type="text"
                  value={trailerIdentity}
                  placeholder="Name <email@example.org>"
                  onChange={(e) => {
                    trailerIdentityTouchedRef.current = true;
                    setTrailerIdentity(e.target.value);
                  }}
                  className="w-full rounded-[6px] border border-black/[0.1] bg-white px-2.5 py-1 font-mono-code text-[11.5px] text-[#1D1D1F] outline-none focus:border-[#0071E3]"
                />
                {missingTrailerIdentity && (
                  <p role="alert" className="text-[11px] text-[#CF222E]">
                    {tr("请填写署名身份（Name <email>），否则不会生成所选 Trailer。")}
                  </p>
                )}
                <label className="flex items-center gap-2 text-[12px] text-[#1D1D1F] cursor-pointer">
                  <input
                    type="checkbox"
                    checked={includeReviewedBy}
                    onChange={(e) => setIncludeReviewedBy(e.target.checked)}
                    className="accent-[#0071E3]"
                  />
                  <span className="font-mono-code">Reviewed-by:</span>
                </label>
                <label className="flex items-center gap-2 text-[12px] text-[#1D1D1F] cursor-pointer">
                  <input
                    type="checkbox"
                    checked={includeAckedBy}
                    onChange={(e) => setIncludeAckedBy(e.target.checked)}
                    className="accent-[#0071E3]"
                  />
                  <span className="font-mono-code">Acked-by:</span>
                </label>
                <label className="flex items-center gap-2 text-[12px] text-[#A1A1AA] cursor-not-allowed">
                  <input type="checkbox" disabled className="accent-[#0071E3]" />
                  <Lock className="w-3 h-3 shrink-0" />
                  <span className="font-mono-code">Signed-off-by:</span>
                  <span className="font-sans text-[10.5px]">{tr("(规范锁定)")}</span>
                </label>
                <label
                  title={
                    hasVerifiedBuild
                      ? tr("已通过守护进程实测验证：{0}", verifiedPassingBuild.recipe_name)
                      : tr("需要当前版本存在守护进程实测通过且工作树未被修改的构建记录后才可启用 Tested-by:")
                  }
                  className={`flex items-center gap-2 text-[12px] ${
                    hasVerifiedBuild
                      ? "text-[#1D1D1F] cursor-pointer"
                      : "text-[#A1A1AA] cursor-not-allowed"
                  }`}
                >
                  <input
                    type="checkbox"
                    checked={includeTestedBy}
                    disabled={!hasVerifiedBuild}
                    onChange={(e) => setIncludeTestedBy(e.target.checked)}
                    className="accent-[#0071E3]"
                  />
                  {!hasVerifiedBuild && <Lock className="w-3 h-3 shrink-0" />}
                  <span className="font-mono-code">Tested-by:</span>
                  <span className="font-sans text-[10.5px]">
                    {hasVerifiedBuild
                      ? tr("(已验证 · {0})", verifiedPassingBuild.recipe_name)
                      : tr("(需本地验证记录)")}
                  </span>
                </label>
                {includeTestedBy && !hasVerifiedBuild && (
                  <p role="alert" className="text-[11px] text-[#8A4B00]">
                    {tr("当前版本暂无有效的守护进程验证记录，Tested-by: 不会写入草稿；请重新运行构建验证。")}
                  </p>
                )}
              </div>
            </div>

            <div className="space-y-2.5 pt-4 hairline-t">
              <div className="flex items-center justify-between text-[11.5px] text-[#6E6E73]">
                <span aria-label={tr("草稿保存状态")}>
                  {saveState === "saving"
                    ? tr("保存中…")
                    : saveState === "saved"
                      ? tr("已保存到 SQLite")
                      : saveState === "dirty"
                        ? tr("未保存更改…")
                        : saveState === "error"
                          ? tr("保存失败")
                          : tr("尚未保存")}
                </span>
                <button
                  type="button"
                  className="inline-flex items-center gap-1 text-[#CF222E] hover:underline cursor-pointer"
                  onClick={handleDeleteDraft}
                >
                  <Trash2 className="w-3 h-3" />
                  {tr("清空草稿")}
                </button>
              </div>

              <button
                type="button"
                disabled={isStaleDraft || sendPreflightLoading}
                className="w-full py-2 px-3 rounded-[8px] bg-[#0071E3] hover:bg-[#0062C4] text-white text-[12.5px] font-medium flex items-center justify-center gap-1.5 transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                onClick={handleOpenSendConfirm}
              >
                <Send className="w-4 h-4" />
                {sendPreflightLoading ? tr("预检中…") : tr("预检并发送回信")}
              </button>
              <button
                type="button"
                disabled={isStaleDraft}
                className="w-full py-2 px-3 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium flex items-center justify-center gap-1.5 transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                onClick={handleRunDryRun}
              >
                <ShieldCheck className="w-4 h-4" />
                {tr("Dry-Run 校验与预览")}
              </button>
              <p className="text-[10.5px] text-[#86868B] text-center">
                {tr("发送前强制经过 Gate 3 人工确认与 SHA-256 单次授权")}
              </p>
            </div>
          </aside>
        </div>
      ) : (
        <section className="w-full rounded-[12px] border border-black/[0.08] bg-white p-4 space-y-3 shadow-[0_1px_3px_rgba(0,0,0,0.03)]">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-2.5">
              <span className="text-[13px] font-semibold text-[#1D1D1F]">
                {tr("GitHub PR 批量 Review 草稿")}
              </span>
              <div role="group" aria-label={tr("Review 决定")} className="seg-track">
                {REVIEW_DECISIONS.map((d) => (
                  <button
                    key={d.id}
                    type="button"
                    disabled={d.id !== "comment" && (selfReview || identity.isLoading)}
                    aria-pressed={reviewDecision === d.id}
                    className={`seg-btn disabled:opacity-40 disabled:cursor-not-allowed text-[12px] py-0.5 px-2.5 ${reviewDecision === d.id ? "active" : ""}`}
                    onClick={() => setReviewDecision(d.id)}
                  >
                    {d.label}
                  </button>
                ))}
              </div>
              {selfReview ? (
                <span className="text-ui-sm text-[#0058B3]">
                  {tr("你是此 PR 的作者，只能选择 Comment 发表评论。")}
                </span>
              ) : viewer && prAuthorLogin ? (
                <span className="text-ui-sm text-[#6E6E73]">{tr("以 @")}{viewer} {tr("评审 @")}{prAuthorLogin} {tr("的 PR")}</span>
              ) : prAuthorLogin && (
                <span className="text-ui-sm text-[#6E6E73]">{identity.isLoading ? tr("正在核对 GitHub 身份…") : tr("未能确认 GitHub 身份，请检查账号与认证。")}</span>
              )}
            </div>

            {activeTarget && (
              <div className="flex items-center gap-2 text-[11.5px] text-[#0058B3] bg-[#0071E3]/[0.06] px-2.5 py-1 rounded-[6px]">
                <span>
                  {tr("回复对象：")}
                  {activeTarget.authorLogin
                    ? `@${activeTarget.authorLogin}`
                    : activeTarget.authorLabel}
                </span>
                <button
                  type="button"
                  className="text-[#6E6E73] hover:text-[#1D1D1F] cursor-pointer"
                  onClick={handleResetToTopLevel}
                >
                  {tr("清除")}
                </button>
              </div>
            )}
          </div>

          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <h3 className="text-ui font-semibold">{tr("评审总结")}</h3>
            </div>
            {sentAndEmpty && <p role="status" className="mb-2 text-ui-sm text-[#1A7F37]">{tr("上次评审已发送")}</p>}
            <ReviewEditor summary translateMode="github_pr_summary" label={tr("PR Review 总结")} value={prSummary}
              onChange={setPrSummary} placeholder={tr("总结本次改动，说明你的建议或疑问…")} />
          </div>

          <div className="space-y-2">
            <h3 className="text-ui font-semibold">
              {tr("行内评论（")}{prInlineComments.length} {tr("条）")}
            </h3>
            {hasUncertainPrLocations && (
              <div
                role="alert"
                className="rounded-[8px] border border-[#FF9500]/40 bg-[#FFF8EB] px-3.5 py-2.5 flex items-start gap-2 text-[12px] text-[#8A4B00]"
              >
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
                <span>
                  {tr("有")} {uncertainCount} {tr("条行内评论在新版本 HEAD 中位置不确定或代码已变化；已保留评论正文，请核对行号、点击「确认位置无误」或删除后再执行 Dry-Run 校验。")}
                </span>
              </div>
            )}
            {prInlineComments.length === 0 ? (
              <div className="rounded-[8px] border border-dashed border-black/[0.12] px-4 py-3 text-[12px] text-[#606067]">
                {tr("在「改动」中点行号旁的「+」添加评论。")}
              </div>
            ) : (
              <ul className="space-y-2">
                {prInlineComments.map((c, idx) => {
                  const cid = c.id ?? `idx-${idx}`;
                  const uncertain = uncertainLocations[cid];
                  const relocated = relocatedLocations[cid];
                  return (
                    <li
                      key={cid}
                      data-pr-inline-comment-id={cid}
                      data-location-status={
                        uncertain
                          ? "uncertain"
                          : relocated
                            ? "remapped"
                            : undefined
                      }
                      className={`rounded-[8px] border px-3.5 py-2.5 space-y-1.5 ${
                        uncertain
                          ? "border-[#FF9500]/45 bg-[#FFFDF7]"
                          : "border-black/[0.07] bg-[#FAFAFB]"
                      }`}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
                        <div className="flex flex-wrap items-center gap-2 min-w-0">
                          <span className="font-mono-code text-ui-sm text-[#0058B3] font-medium [overflow-wrap:anywhere]">
                            {formatLineLabel(c)}
                          </span>
                          {uncertain && (
                            <span className="px-1.5 py-0.5 rounded-[4px] bg-[#FF9500]/15 text-[#8A4B00] font-medium shrink-0">
                              {tr("位置待确认")}
                            </span>
                          )}
                          {!uncertain && relocated && (
                            <span className="px-1.5 py-0.5 rounded-[4px] bg-[#0071E3]/10 text-[#0058B3] font-medium shrink-0">
                              {tr("已重映射")}
                            </span>
                          )}
                          {c.thread_id && (
                            <span className="font-mono-code text-[#86868B] shrink-0">
                              {c.thread_id}
                            </span>
                          )}
                          {c.source_label && (
                            <span className="text-[#C26A00] shrink-0">
                              {c.source_label}
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-2 shrink-0">
                          {uncertain && (
                            <button
                              type="button"
                              aria-label={tr("确认位置无误 {0}", formatLineLabel(c))}
                              className="text-[#0071E3] hover:underline cursor-pointer"
                              onClick={() => handleConfirmPrInlineLocation(cid)}
                            >
                              {tr("确认位置无误")}
                            </button>
                          )}
                          <button
                            type="button"
                            aria-label={tr("移除行内评论 {0}", formatLineLabel(c))}
                            className="text-[#CF222E] hover:underline cursor-pointer"
                            onClick={() => handleDeletePrInlineComment(cid)}
                          >
                            {tr("删除")}
                          </button>
                        </div>
                      </div>
                      {uncertain && (
                        <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-[#8A4B00] bg-[#FFF8EB] rounded-[6px] px-2.5 py-1.5">
                          <span>{uncertain.message}</span>
                          <label className="inline-flex items-center gap-1 shrink-0">
                            <span>{tr("新行号")}</span>
                            <input
                              type="number"
                              min={1}
                              aria-label={tr("调整行号 {0}", formatLineLabel(c))}
                              defaultValue={c.start_line}
                              onBlur={(e) => {
                                const parsed = Number.parseInt(e.target.value, 10);
                                if (Number.isInteger(parsed) && parsed >= 1 && parsed !== c.start_line) {
                                  handleUpdatePrInlineLine(cid, parsed);
                                }
                              }}
                              className="w-16 rounded-[4px] border border-[#FF9500]/40 bg-white px-1.5 py-0.5 font-mono-code text-[11px] text-[#1D1D1F] outline-none focus:border-[#0071E3]"
                            />
                          </label>
                        </div>
                      )}
                      {!uncertain && relocated && (
                        <div className="text-[11px] text-[#0058B3] bg-[#0071E3]/[0.06] rounded-[6px] px-2.5 py-1">
                          {relocated.message}
                        </div>
                      )}
                      <ReviewEditor
                        label={tr("行内评论 {0}", formatLineLabel(c))}
                        translateMode="github_pr_comment"
                        value={c.body}
                        onChange={(body) => handleUpdatePrInlineBody(cid, body)}
                        placeholder={tr("针对这段代码发表评论…")}
                      />
                    </li>
                  );
                })}
              </ul>
            )}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3 pt-3 hairline-t">
            <div className="flex items-center gap-3 text-[11.5px] text-[#6E6E73]">
              <span aria-label={tr("草稿保存状态")}>
                {sentAndEmpty ? tr("暂无新草稿") : saveState === "saving"
                  ? tr("保存中…")
                  : saveState === "saved"
                    ? tr("已保存到 SQLite")
                    : saveState === "dirty"
                      ? tr("未保存更改…")
                      : saveState === "error"
                        ? tr("保存失败")
                        : tr("尚未保存")}
              </span>
              <button
                type="button"
                className="inline-flex items-center gap-1 text-[#CF222E] hover:underline cursor-pointer disabled:hidden"
                disabled={sentAndEmpty}
                onClick={handleDeleteDraft}
              >
                <Trash2 className="w-3 h-3" />
                {tr("清空草稿")}
              </button>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={sentAndEmpty || invalidDecision || isStaleDraft || hasUncertainPrLocations}
                className="px-4 py-2 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                onClick={handleRunDryRun}
              >
                <ShieldCheck className="w-4 h-4" />
                {tr("Dry-Run 校验与预览")}
              </button>
              <button
                type="button"
                disabled={
                  isStaleDraft ||
                  sentAndEmpty || invalidDecision || hasUncertainPrLocations ||
                  sendPreflightLoading
                }
                className="px-4 py-2 rounded-[8px] bg-[#0071E3] hover:bg-[#0062C4] text-white text-[12.5px] font-medium inline-flex items-center gap-1.5 transition-colors cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
                onClick={handleOpenSendConfirm}
              >
                <Send className="w-4 h-4" />
                {sendPreflightLoading ? tr("预检中…") : tr("预检并提交 Review")}
              </button>
            </div>
          </div>
        </section>
      )}

      {saveError && (
        <div
          role="alert"
          className="w-full rounded-[8px] border border-[#CF222E]/25 bg-[#FFF3F2] px-4 py-2.5 text-[12px] text-[#7C1D24]"
        >
          {saveError}
        </div>
      )}

      {visibleDryRun && (
        <section
          aria-label={tr("Dry-Run 校验预览")}
          className="w-full rounded-[12px] border border-black/[0.08] bg-white p-5 space-y-3 shadow-[0_1px_3px_rgba(0,0,0,0.03)]"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-[13px] font-semibold">
              {visibleDryRun.ok ? (
                <CheckCircle2 className="w-4 h-4 text-[#1A7F37]" />
              ) : (
                <AlertTriangle className="w-4 h-4 text-[#CF222E]" />
              )}
              <span
                className={
                  visibleDryRun.ok ? "text-[#1A7F37]" : "text-[#CF222E]"
                }
              >
                {visibleDryRun.ok ? tr("校验通过（只读演练）") : tr("校验未通过")}
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-3 font-mono-code text-[11px] text-[#6E6E73]">
              <span>audit_log #{visibleDryRun.dry_run_audit_id}</span>
            </div>
          </div>

          <p className="text-[11.5px] text-[#6E6E73]">
            {formatDryRunNotice(visibleDryRun)}
          </p>

          {visibleDryRun.errors.length > 0 && (
            <ul className="rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 px-3.5 py-2.5 space-y-1 text-[12px] text-[#7C1D24]">
              {visibleDryRun.errors.map((err, idx) => (
                <li key={`${err.code}:${idx}`}>
                  <span className="font-mono-code font-medium">{err.field}</span>:{" "}
                  {err.message}
                </li>
              ))}
            </ul>
          )}

          {visibleDryRun.warnings.length > 0 && (
            <ul className="rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 px-3.5 py-2.5 space-y-1 text-[12px] text-[#8A4B00]">
              {visibleDryRun.warnings.map((w, idx) => (
                <li key={`${w.code}:${idx}`}>
                  <span className="font-mono-code font-medium">{w.field}</span>:{" "}
                  {w.message}
                </li>
              ))}
            </ul>
          )}

          {visibleDryRun.payload.kind === "github_pr_review" ? (
            <div className="space-y-3">
              <GithubReviewPreview payload={visibleDryRun.payload} />
              <details>
                <summary className="cursor-pointer text-ui-sm text-[#62626B]">{tr("查看原始 JSON")}</summary>
                <pre aria-label={tr("完整只读预览")} className="mt-2 overflow-x-auto font-mono-code text-code">
                  {visibleDryRun.preview_text}
                </pre>
              </details>
            </div>
          ) : (
            <pre
              aria-label={tr("完整只读预览")}
              className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] px-4 py-3 font-mono-code text-code leading-[1.6] text-[#1D1D1F] overflow-x-auto whitespace-pre"
            >
              {visibleDryRun.preview_text}
            </pre>
          )}
        </section>
      )}

      {isML && lastMailOutcome && (
        <section
          aria-label={tr("最近一次发信结果")}
          className={`w-full rounded-[12px] border p-4 space-y-2.5 text-[12px] ${
            lastMailOutcome.delivery.status === "sent"
              ? "border-[#34C759]/30 bg-[#F2FBF4]"
              : "border-[#FF9500]/35 bg-[#FFF8EB]"
          }`}
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 font-semibold text-[#1D1D1F]">
              {lastMailOutcome.delivery.status === "sent" ? (
                <CheckCircle2 className="w-4 h-4 text-[#1A7F37]" />
              ) : (
                <AlertTriangle className="w-4 h-4 text-[#9A5B00]" />
              )}
              <span>
                {tr("投递状态：")}{lastMailOutcome.delivery.status}（
                {lastMailOutcome.delivery.sent_count}/
                {lastMailOutcome.delivery.total_messages} {tr("已发送 ·")}{" "}
                {lastMailOutcome.delivery.transport === "b4_send"
                  ? "b4 send"
                  : "git send-email"}
                ）
              </span>
            </div>
            <span className="font-mono-code text-[11px] text-[#6E6E73]">
              {lastMailOutcome.delivery.id}
            </span>
          </div>
          {lastMailOutcome.delivery.error_summary && (
            <p className="text-[#7C1D24]">
              {lastMailOutcome.delivery.error_summary}
            </p>
          )}
          <ul className="space-y-1 font-mono-code text-[11.5px]">
            {lastMailOutcome.delivery.messages.map((m) => (
              <li
                key={m.id}
                className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[#1D1D1F]"
              >
                <span className="text-[#6E6E73]">{m.label}</span>
                <span>[{m.status}]</span>
                <span>{m.subject}</span>
                {m.message_id && (
                  <span className="text-[#6E6E73]">({m.message_id})</span>
                )}
                {m.error_message && (
                  <span className="text-[#CF222E]">— {m.error_message}</span>
                )}
              </li>
            ))}
          </ul>
        </section>
      )}

      {!isML && lastGithubOutcome && (
        <section
          aria-label={tr("最近一次 GitHub Review 提交结果")}
          className={`w-full rounded-[12px] border p-4 space-y-1.5 text-[12px] ${
            lastGithubOutcome.submission.status === "submitted"
              ? "border-[#34C759]/30 bg-[#F2FBF4]"
              : "border-[#FF9500]/35 bg-[#FFF8EB]"
          }`}
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 font-semibold text-[#1D1D1F]">
              {lastGithubOutcome.submission.status === "submitted" ? (
                <CheckCircle2 className="w-4 h-4 text-[#1A7F37]" />
              ) : (
                <AlertTriangle className="w-4 h-4 text-[#9A5B00]" />
              )}
              <span>
                {tr("GitHub Review 已处理：")}{lastGithubOutcome.submission.repo_slug} #
                {lastGithubOutcome.submission.pr_number} ·{" "}
                {githubSubmissionStatusBadge(lastGithubOutcome.submission.status).label}（
                {decisionLabels[lastGithubOutcome.submission.decision]}）
              </span>
            </div>
            {lastGithubOutcome.submission.github_html_url &&
              isSafeHttpUrl(lastGithubOutcome.submission.github_html_url) && (
                <a
                  href={lastGithubOutcome.submission.github_html_url}
                  target="_blank"
                  rel="noreferrer noopener"
                  className="inline-flex items-center gap-1 text-[#0071E3] hover:underline"
                >
                  <span>{tr("打开 GitHub Review")}</span>
                  <ExternalLink className="w-3 h-3" />
                </a>
              )}
          </div>
          {lastGithubOutcome.submission.error_message && (
            <p className="text-[#7C1D24]">
              {lastGithubOutcome.submission.error_message}
            </p>
          )}
        </section>
      )}

      {authenticated &&
        (isML ? (
          <MailDeliveryHistory
            deliveries={mailDeliveries}
            isLoading={mailDeliveriesQuery.isLoading}
            isError={mailDeliveriesQuery.isError}
            errorMessage={
              mailDeliveriesQuery.error instanceof Error
                ? mailDeliveriesQuery.error.message
                : null
            }
            resumingDeliveryId={resumingDeliveryId}
            defaultExpandedId={lastMailOutcome?.delivery.id ?? null}
            onRefresh={() => void mailDeliveriesQuery.refetch()}
            onResumeDelivery={(delivery) =>
              void handleOpenResumeConfirm(delivery)
            }
          />
        ) : (
          <GithubReviewHistory
            submissions={githubSubmissions}
            isLoading={githubSubmissionsQuery.isLoading}
            isError={githubSubmissionsQuery.isError}
            errorMessage={
              githubSubmissionsQuery.error instanceof Error
                ? githubSubmissionsQuery.error.message
                : null
            }
            onRefresh={() => void githubSubmissionsQuery.refetch()}
          />
        ))}

      {visibleConfirmSession && (
        <OutboundConfirmModal
          open={true}
          title={
            visibleConfirmSession.mode === "resume"
              ? tr("确认继续发送未成功补丁 (Resume)")
              : isML
                ? tr("确认发送 Mailing List 回信")
                : tr("确认提交 GitHub PR Review")
          }
          payload={visibleConfirmSession.payload}
          options={visibleConfirmSession.options}
          preflight={visibleConfirmSession.preflight}
          previewText={visibleConfirmSession.previewText}
          initialTransport={visibleConfirmSession.transport}
          allowTransportChoice={false}
          isResume={visibleConfirmSession.mode === "resume"}
          resumeDeliveryId={visibleConfirmSession.resumeDeliveryId ?? null}
          onClose={() => setConfirmSession(null)}
          onExecute={handleExecuteConfirmedOutbound}
          onRecheckStaleHead={!isML ? handleRecheckStaleHead : undefined}
        />
      )}
    </div>
  );
}
