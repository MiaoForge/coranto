import type {
  ApiProviderConfigDto,
  ListTranslationModelsResponse,
  ProviderPreferences,
  ProviderProbeResult,
  TranslateMode,
  TranslateTextResponse,
  TranslationModelDto,
  TranslationModelInfoResponse,
  TranslationProbeResponse,
  TranslationSettingsDto,
  TranslationVendor,
} from "../generated";
import type { IndexStatus, UpdateStatus } from "../generated";
import type {
  TokenSample, UsageReport,
  AgentBuildNoteDto,
  ProjectStorageDto, CompilationStatsDto,
  StorageDetailsDto,
  AgentContextAttachment,
  AgentProviderChoice,
  AgentProvidersResponse,
  AgentReviewCommentDto,
  AgentReviewSeverity,
  AgentReviewSide,
  AgentRunDto,
  AgentRunStatus,
  AgentSuggestionDecision,
  AgentSuggestionStatus,
  AgentSuggestionsResponse,
  ApiErrorBody,
  AuthorChecklistEntryDto,
  AuthorFeedbackChecklistDto,
  AuthorFeedbackKind,
  AuthorIterationResultDto,
  AuthorVerificationOutcomeDto,
  AuthorVersionBumpDto,
  B4TrailersUpdateResponse,
  BuildLogStream,
  BuildRecipeDto,
  BuildRecipeKind,
  BuildRecipeStepDto,
  BuildRunListResponse,
  CancelEnsembleRunResponse,
  CheckpatchDiagnosticDto,
  CheckpatchSeverity,
  CollectedTrailerDto,
  CoverLetterDraftDto,
  DaemonHealth,
  DaemonInfo,
  DeleteReplyDraftResponse,
  DiagnosticLogBundleDto,
  DiffContextLineDto,
  DiffContextResponse,
  DiffContextSide,
  DiffFileDto,
  DiffFileStatus,
  DiffHunkDto,
  DiffLineDto,
  DiffLineKind,
  DiscoveredMailingListDto,
  DiscoveredMailingListsResponse,
  DiscussionMessageDto,
  DraftDryRunResponse,
  DraftInlineCommentDto,
  EnsembleClusterDecisionKind,
  EnsembleClusterDecisionResponse,
  EnsembleClusterDto,
  EnsembleClusterKind,
  EnsembleDiffTruncationDto,
  EnsembleFindingCategory,
  EnsembleFindingDto,
  EnsembleFindingSeverity,
  EnsembleProviderAttributionDto,
  EnsembleProviderOutcomeDto,
  EnsembleProviderStatus,
  EnsembleRunListResponse,
  EnsembleRunRecordDto,
  EnsembleRunResultDto,
  EnsembleRunStatus,
  EnsembleStance,
  EnsembleStanceGroupDto,
  ExportBuildRecipeDto,
  ExportDraftDto,
  ExportRepositoryDto,
  ExportRoleOverrideDto,
  ExportSubscriptionDto,
  ExportTriageOverrideDto,
  ExportViewedFileDto,
  FileLineRef,
  FrontendLogEventResponse,
  GetReplyDraftResponse,
  GithubDiffSide,
  GithubHeadFreshnessDto,
  GithubAuthAccountDto,
  GithubAuthStatusResponse,
  GithubRepoSearchItemDto,
  GithubRepoSearchResponse,
  GithubReviewDecision,
  GithubReviewSubmissionDto,
  GithubReviewSubmissionStatus,
  InboxItemSummaryDto,
  InboxListResponse,
  InspectLocalRepoResponse,
  IssueApprovalTokenResponse,
  ItemDetailResponse,
  ItemDiffResponse,
  SourceResponse,
  WorkbenchResponse,
  WorkspaceSession,
  ItemDiscussionResponse,
  ItemRole,
  LocalGitRemoteDto,
  LogEntryDto,
  LogFormat,
  LogLevel,
  LogListResponse,
  MailTrailer,
  NavigationTargetDto,
  OutboundActionKind,
  OutboundMailDeliveryDto,
  OutboundMailDeliveryStatus,
  OutboundMailMessageRecordDto,
  OutboundMailMessageStatus,
  OutboundMailTransport,
  OutboundPayloadDto,
  PinnedRepoTileDto,
  PinnedRepoTilesResponse,
  PrChecksState,
  PreSendCheckResponse,
  PreSendIssueDto,
  PreSendIssueSeverity,
  ProtocolKind,
  ProviderAuthState,
  ProviderKind,
  ProviderStatusDto,
  PtyServerFrame,
  RangeDiffEntryDto,
  RangeDiffEntryStatus,
  RangeDiffResponse,
  ReplyDraftDto,
  RepositoryDto,
  ResumeOutboundMailPreflightResponse,
  SaveCoverLetterResponse,
  SaveReplyDraftResponse,
  SendOutboundMailResponse,
  SeriesChangelogEntryDto,
  SeriesCheckpatchResponse,
  SeriesCommitDto,
  SeriesMaintainersResponse,
  SeriesPreflightResponse,
  SeriesPrepResponse,
  SeriesRecipientDto,
  SeriesReorderResponse,
  SeriesToolAvailabilityDto,
  SeriesToolStatusDto,
  SessionInfo,
  SetFileViewedResponse,
  StateExportDto,
  SubmitGithubPrReviewResponse,
  SubscriptionDto,
  SubscriptionKind,
  SyncRunResultDto,
  SyncStatus,
  TranslateDraftResponse,
  TranslateTargetKind,
  TriageMutationResponse,
  UpdateItemReadStateResponse,
  TriageState,
  UnavailableReason,
  UpdateAgentSuggestionResponse,
  VerificationRunDto,
  VerificationRunStatus,
  VerificationRunStepDto,
  VerificationSource,
  VerificationStepStatus,
  WorktreeDiskSummaryDto,
  WorktreeDto,
  WorktreeListResponse,
  WorktreeStatus,
  WorkbenchChangeKind,
  WsServerEvent,
} from "../generated";

type JsonRecord = Record<string, unknown>;

function isRecord(value: unknown): value is JsonRecord {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function asRecord(value: unknown, label: string): JsonRecord {
  if (!isRecord(value)) {
    throw new Error(`Expected object for ${label}`);
  }
  return value;
}

function reqString(obj: JsonRecord, key: string, label: string): string {
  const v = obj[key];
  if (typeof v !== "string") {
    throw new Error(`Expected string at ${label}.${key}`);
  }
  return v;
}

function optString(obj: JsonRecord, key: string, label: string): string | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v !== "string") {
    throw new Error(`Expected optional string at ${label}.${key}`);
  }
  return v;
}

function reqNumber(obj: JsonRecord, key: string, label: string): number {
  const v = obj[key];
  if (typeof v !== "number" || !Number.isFinite(v)) {
    throw new Error(`Expected finite number at ${label}.${key}`);
  }
  return v;
}

function optNumber(obj: JsonRecord, key: string, label: string): number | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v !== "number" || !Number.isFinite(v)) {
    throw new Error(`Expected optional finite number at ${label}.${key}`);
  }
  return v;
}

function reqBoolean(obj: JsonRecord, key: string, label: string): boolean {
  const v = obj[key];
  if (typeof v !== "boolean") {
    throw new Error(`Expected boolean at ${label}.${key}`);
  }
  return v;
}

function optBoolean(obj: JsonRecord, key: string, label: string): boolean | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (typeof v !== "boolean") {
    throw new Error(`Expected optional boolean at ${label}.${key}`);
  }
  return v;
}

function optStringArray(obj: JsonRecord, key: string, label: string): string[] | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (!Array.isArray(v)) {
    throw new Error(`Expected optional string array at ${label}.${key}`);
  }
  return v.map((entry, idx) => {
    if (typeof entry !== "string") {
      throw new Error(`Expected string at ${label}.${key}[${idx}]`);
    }
    return entry;
  });
}

function optPrChecksState(
  obj: JsonRecord,
  key: string,
  label: string,
): PrChecksState | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  if (v === "passing" || v === "failing" || v === "running" || v === "none") {
    return v;
  }
  throw new Error(`Invalid PrChecksState at ${label}.${key}`);
}

function reqArray<T>(
  value: unknown,
  label: string,
  decodeItem: (item: unknown, itemLabel: string) => T,
): T[] {
  if (!Array.isArray(value)) {
    throw new Error(`Expected array for ${label}`);
  }
  return value.map((item, idx) => decodeItem(item, `${label}[${idx}]`));
}

function decodeProtocolKind(value: unknown, label: string): ProtocolKind {
  if (value === "mailing_list" || value === "github_pr") {
    return value;
  }
  throw new Error(`Invalid ProtocolKind at ${label}`);
}

function decodeItemRole(value: unknown, label: string): ItemRole {
  if (value === "to_review" || value === "authored" || value === "watching") {
    return value;
  }
  throw new Error(`Invalid ItemRole at ${label}`);
}

function decodeTriageState(value: unknown, label: string): TriageState {
  if (
    value === "inbox" ||
    value === "snoozed" ||
    value === "muted" ||
    value === "archived"
  ) {
    return value;
  }
  throw new Error(`Invalid TriageState at ${label}`);
}

export function decodeStorage(value: unknown): ProjectStorageDto[] {
  if (!Array.isArray(value)) throw new Error("Expected project storage list");
  return value.map((row: unknown) => {
    const obj = asRecord(row, "ProjectStorage");
    const count = (key: string) => {
      const n = reqNumber(obj, key, "ProjectStorage");
      if (!Number.isSafeInteger(n) || n < 0) throw new Error("Invalid storage count");
      return n;
    };
    return {
      repo_id: reqString(obj, "repo_id", "ProjectStorage"),
      git_bytes: count("git_bytes"),
      cache_bytes: count("cache_bytes"),
      index_bytes: count("index_bytes"),
      artifact_bytes: count("artifact_bytes"),
      worktree_bytes: count("worktree_bytes"),
      metadata_bytes: count("metadata_bytes"),
      worktree_count: count("worktree_count"),
      measured_at: count("measured_at"),
      partial: reqBoolean(obj, "partial", "ProjectStorage"),
    };
  });
}

export function decodePrRefresh(value: unknown) {
  const obj = asRecord(value, "PrRefreshStatus");
  const field = (key: string) => obj[key] === null ? null : reqNumber(obj, key, "PrRefreshStatus");
  return {
    last_success: field("last_success"),
    remaining: field("remaining"),
    limit: field("limit"),
    paused_until: field("paused_until"),
    spent: reqNumber(obj, "spent", "PrRefreshStatus"),
    failed: reqBoolean(obj, "failed", "PrRefreshStatus"),
  };
}

export function decodePrPage(value: unknown) {
  const obj = asRecord(value, "PrPage");
  return {
    next: obj.next === null ? null : reqString(obj,"next","PrPage"),
    count: reqNumber(obj,"count","PrPage"),
    total: reqNumber(obj,"total","PrPage"),
    cached: reqBoolean(obj,"cached","PrPage"),
    limited: reqBoolean(obj,"limited","PrPage"),
  };
}
export function decodePrLabels(value: unknown) {
  if (!Array.isArray(value)) throw new Error("Expected labels");
  return value.map((row:unknown) => {
    const obj = asRecord(row,"PrLabel");
    return { name:reqString(obj,"name","PrLabel"), color:reqString(obj,"color","PrLabel"), local_count:optNumber(obj,"local_count","PrLabel") ?? 0 };
  });
}

function decodeSyncStatus(value: unknown, label: string): SyncStatus {
  if (
    value === "cancelled" ||
    value === "idle" ||
    value === "running" ||
    value === "succeeded" ||
    value === "failed"
  ) {
    return value;
  }
  throw new Error(`Invalid SyncStatus at ${label}`);
}

function decodeSubscriptionKind(value: unknown, label: string): SubscriptionKind {
  if (
    value === "lei_query" ||
    value === "b4_mbox" ||
    value === "github_pr_query" ||
    value === "github_pr_number"
  ) {
    return value;
  }
  throw new Error(`Invalid SubscriptionKind at ${label}`);
}

function decodeAuthorFeedbackKind(value: unknown, label: string): AuthorFeedbackKind {
  if (
    value === "failing_check" ||
    value === "reviewer_comment" ||
    value === "reviewer_reply"
  ) {
    return value;
  }
  throw new Error(`Invalid AuthorFeedbackKind at ${label}`);
}

export function isApiErrorBody(value: unknown): value is ApiErrorBody {
  return (
    isRecord(value) &&
    typeof value.code === "string" &&
    typeof value.message === "string"
  );
}

export function decodeDaemonHealth(value: unknown): DaemonHealth {
  const obj = asRecord(value, "DaemonHealth");
  return {
    status: reqString(obj, "status", "DaemonHealth"),
    version: reqString(obj, "version", "DaemonHealth"),
  };
}

export function decodeDaemonInfo(value: unknown): DaemonInfo {
  const obj = asRecord(value, "DaemonInfo");
  return {
    name: reqString(obj, "name", "DaemonInfo"),
    version: reqString(obj, "version", "DaemonInfo"),
    api_version: reqString(obj, "api_version", "DaemonInfo"),
    bind_addr: reqString(obj, "bind_addr", "DaemonInfo"),
    static_assets_available: reqBoolean(obj, "static_assets_available", "DaemonInfo"),
    git_identity: optString(obj, "git_identity", "DaemonInfo"),
  };
}

export function decodeSessionInfo(value: unknown): SessionInfo {
  const obj = asRecord(value, "SessionInfo");
  return {
    csrf_token: reqString(obj, "csrf_token", "SessionInfo"),
    expires_at_unix_secs: reqNumber(obj, "expires_at_unix_secs", "SessionInfo"),
  };
}

export function decodeInboxItemSummary(
  value: unknown,
  label = "InboxItemSummaryDto",
): InboxItemSummaryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    repo_slug: reqString(obj, "repo_slug", label),
    repo_display_name: reqString(obj, "repo_display_name", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    external_id: reqString(obj, "external_id", label),
    role: decodeItemRole(obj.role, `${label}.role`),
    title: reqString(obj, "title", label),
    author_name: reqString(obj, "author_name", label),
    author_email: optString(obj, "author_email", label),
    latest_revision: reqString(obj, "latest_revision", label),
    status: reqString(obj, "status", label),
    triage_state: decodeTriageState(obj.triage_state, `${label}.triage_state`),
    snooze_until: optNumber(obj, "snooze_until", label),
    ci_summary: optString(obj, "ci_summary", label),
    message_or_comment_count: reqNumber(obj, "message_or_comment_count", label),
    search_snippet: optString(obj, "search_snippet", label),
    search_score: optNumber(obj, "search_score", label),
    pr_number: optNumber(obj, "pr_number", label),
    is_draft: optBoolean(obj, "is_draft", label),
    has_conflicts: optBoolean(obj, "has_conflicts", label),
    review_decision: optString(obj, "review_decision", label),
    labels: optStringArray(obj, "labels", label),
    additions: optNumber(obj, "additions", label),
    deletions: optNumber(obj, "deletions", label),
    checks_state: optPrChecksState(obj, "checks_state", label),
    checks_passed: optNumber(obj, "checks_passed", label),
    checks_total: optNumber(obj, "checks_total", label),
    approval_count: optNumber(obj, "approval_count", label),
    cached_revision: optString(obj, "cached_revision", label),
    detail_pending: optBoolean(obj, "detail_pending", label),
    review_requested_for_me: optBoolean(obj, "review_requested_for_me", label),
    has_unread_updates: optBoolean(obj, "has_unread_updates", label),
    unread_comment_count: optNumber(obj, "unread_comment_count", label),
    has_new_commits: optBoolean(obj, "has_new_commits", label),
    last_seen_updated_at: optNumber(obj, "last_seen_updated_at", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeInboxListResponse(value: unknown): InboxListResponse {
  const obj = asRecord(value, "InboxListResponse");
  return {
    items: reqArray(obj.items, "InboxListResponse.items", decodeInboxItemSummary),
    total: reqNumber(obj, "total", "InboxListResponse"),
    limit: reqNumber(obj, "limit", "InboxListResponse"),
    offset: reqNumber(obj, "offset", "InboxListResponse"),
    has_more: reqBoolean(obj, "has_more", "InboxListResponse"),
  };
}

function decodePinnedRepoTile(value: unknown, label: string): PinnedRepoTileDto {
  const obj = asRecord(value, label);
  return {
    slot: reqNumber(obj, "slot", label),
    repo_id: reqString(obj, "repo_id", label),
    slug: reqString(obj, "slug", label),
    display_name: reqString(obj, "display_name", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    to_review_count: reqNumber(obj, "to_review_count", label),
    authored_count: reqNumber(obj, "authored_count", label),
    active_count: reqNumber(obj, "active_count", label),
    snoozed_count: reqNumber(obj, "snoozed_count", label),
    archived_count: reqNumber(obj, "archived_count", label),
    muted_count: reqNumber(obj, "muted_count", label),
    failing_checks_count: reqNumber(obj, "failing_checks_count", label),
    last_synced_at: optNumber(obj, "last_synced_at", label),
    sync_status: decodeSyncStatus(obj.sync_status, `${label}.sync_status`),
  };
}

export function decodePinnedRepoTilesResponse(value: unknown): PinnedRepoTilesResponse {
  const obj = asRecord(value, "PinnedRepoTilesResponse");
  return {
    tiles: reqArray(obj.tiles, "PinnedRepoTilesResponse.tiles", decodePinnedRepoTile),
  };
}

function decodeFileLineRef(value: unknown, label: string): FileLineRef {
  const obj = asRecord(value, label);
  return {
    path: reqString(obj, "path", label),
    start_line: reqNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
  };
}

function decodeAuthorChecklistEntry(
  value: unknown,
  label: string,
): AuthorChecklistEntryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    kind: decodeAuthorFeedbackKind(obj.kind, `${label}.kind`),
    title: reqString(obj, "title", label),
    author: optString(obj, "author", label),
    body: reqString(obj, "body", label),
    source_id: reqString(obj, "source_id", label),
    file_path: optString(obj, "file_path", label),
    start_line: optNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
    details_url: optString(obj, "details_url", label),
    is_resolved: reqBoolean(obj, "is_resolved", label),
    is_outdated: reqBoolean(obj, "is_outdated", label),
    file_refs: reqArray(obj.file_refs, `${label}.file_refs`, decodeFileLineRef),
    timestamp: reqNumber(obj, "timestamp", label),
  };
}

function decodeAuthorFeedbackChecklist(
  value: unknown,
  label: string,
): AuthorFeedbackChecklistDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    entries: reqArray(obj.entries, `${label}.entries`, decodeAuthorChecklistEntry),
    failing_check_count: reqNumber(obj, "failing_check_count", label),
    feedback_comment_count: reqNumber(obj, "feedback_comment_count", label),
  };
}

function decodeNavigationTarget(
  value: unknown,
  label: string,
): NavigationTargetDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    label: reqString(obj, "label", label),
    subtitle: optString(obj, "subtitle", label),
    patch_index: optNumber(obj, "patch_index", label),
    message_id: optString(obj, "message_id", label),
    file_path: optString(obj, "file_path", label),
  };
}

export function decodeItemDetailResponse(value: unknown): ItemDetailResponse {
  const obj = asRecord(value, "ItemDetailResponse");
  const checklistRaw = obj.author_checklist;
  return {
    item: decodeInboxItemSummary(obj.item, "ItemDetailResponse.item"),
    pr_author_login: optString(obj, "pr_author_login", "ItemDetailResponse"),
    pr_body_markdown: optString(obj, "pr_body_markdown", "ItemDetailResponse"),
    base_ref: optString(obj, "base_ref", "ItemDetailResponse"),
    base_sha: optString(obj, "base_sha", "ItemDetailResponse"),
    head_ref: optString(obj, "head_ref", "ItemDetailResponse"),
    head_sha: optString(obj, "head_sha", "ItemDetailResponse"),
    mergeable_state: optString(obj, "mergeable_state", "ItemDetailResponse"),
    mail_message_count: reqNumber(obj, "mail_message_count", "ItemDetailResponse"),
    pr_comment_count: reqNumber(obj, "pr_comment_count", "ItemDetailResponse"),
    pr_check_count: reqNumber(obj, "pr_check_count", "ItemDetailResponse"),
    author_checklist:
      checklistRaw === undefined || checklistRaw === null
        ? undefined
        : decodeAuthorFeedbackChecklist(
            checklistRaw,
            "ItemDetailResponse.author_checklist",
          ),
    navigation_targets: reqArray(
      obj.navigation_targets,
      "ItemDetailResponse.navigation_targets",
      decodeNavigationTarget,
    ),
  };
}

function decodeDiscussionMessage(
  value: unknown,
  label: string,
): DiscussionMessageDto {
  const obj = asRecord(value, label);
  return {
    review_id: optString(obj,"review_id",label),
    diff_hunk: optString(obj,"diff_hunk",label),
    id: reqString(obj, "id", label),
    message_id: optString(obj, "message_id", label),
    parent_id: optString(obj, "parent_id", label),
    depth: reqNumber(obj, "depth", label),
    author_name: reqString(obj, "author_name", label),
    author_address: optString(obj, "author_address", label),
    author_login: optString(obj, "author_login", label),
    subject: optString(obj, "subject", label),
    body: reqString(obj, "body", label),
    sent_at: reqNumber(obj, "sent_at", label),
    revision: optString(obj, "revision", label),
    patch_index: optNumber(obj, "patch_index", label),
    is_reply: reqBoolean(obj, "is_reply", label),
    thread_id: optString(obj, "thread_id", label),
    file_path: optString(obj, "file_path", label),
    diff_side: optString(obj, "diff_side", label),
    start_line: optNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
    is_resolved: reqBoolean(obj, "is_resolved", label),
    is_outdated: reqBoolean(obj, "is_outdated", label),
    file_refs: reqArray(obj.file_refs, `${label}.file_refs`, decodeFileLineRef),
  };
}

function decodeDiffFileStatus(value: unknown, label: string): DiffFileStatus {
  if (
    value === "added" ||
    value === "modified" ||
    value === "deleted" ||
    value === "renamed" ||
    value === "binary"
  ) {
    return value;
  }
  throw new Error(`Invalid DiffFileStatus at ${label}`);
}

function decodeDiffLineKind(value: unknown, label: string): DiffLineKind {
  if (value === "context" || value === "deletion" || value === "addition") {
    return value;
  }
  throw new Error(`Invalid DiffLineKind at ${label}`);
}

function decodeDiffLine(value: unknown, label: string): DiffLineDto {
  const obj = asRecord(value, label);
  return {
    kind: decodeDiffLineKind(obj.kind, `${label}.kind`),
    old_line: optNumber(obj, "old_line", label),
    new_line: optNumber(obj, "new_line", label),
    content: reqString(obj, "content", label),
    no_newline_at_eof: reqBoolean(obj, "no_newline_at_eof", label),
  };
}

function decodeDiffHunk(value: unknown, label: string): DiffHunkDto {
  const obj = asRecord(value, label);
  return {
    header: reqString(obj, "header", label),
    old_start: reqNumber(obj, "old_start", label),
    old_lines: reqNumber(obj, "old_lines", label),
    new_start: reqNumber(obj, "new_start", label),
    new_lines: reqNumber(obj, "new_lines", label),
    lines: reqArray(obj.lines, `${label}.lines`, decodeDiffLine),
  };
}

function decodeDiffFile(value: unknown, label: string): DiffFileDto {
  const obj = asRecord(value, label);
  return {
    old_path: optString(obj, "old_path", label),
    new_path: optString(obj, "new_path", label),
    display_path: reqString(obj, "display_path", label),
    status: decodeDiffFileStatus(obj.status, `${label}.status`),
    additions: reqNumber(obj, "additions", label),
    deletions: reqNumber(obj, "deletions", label),
    viewed: reqBoolean(obj, "viewed", label),
    old_oid: optString(obj, "old_oid", label),
    new_oid: optString(obj, "new_oid", label),
    patch_index: optNumber(obj, "patch_index", label),
    message_id: optString(obj, "message_id", label),
    hunks: reqArray(obj.hunks, `${label}.hunks`, decodeDiffHunk),
  };
}

function decodeStringItem(value: unknown, label: string): string {
  if (typeof value !== "string") {
    throw new Error(`Expected string at ${label}`);
  }
  return value;
}

export function decodeItemDiffResponse(value: unknown): ItemDiffResponse {
  const obj = asRecord(value, "ItemDiffResponse");
  return {
    item_id: reqString(obj, "item_id", "ItemDiffResponse"),
    protocol: decodeProtocolKind(obj.protocol, "ItemDiffResponse.protocol"),
    revision: reqString(obj, "revision", "ItemDiffResponse"),
    available_revisions: reqArray(
      obj.available_revisions,
      "ItemDiffResponse.available_revisions",
      decodeStringItem,
    ),
    files: reqArray(obj.files, "ItemDiffResponse.files", decodeDiffFile),
    total_additions: reqNumber(obj, "total_additions", "ItemDiffResponse"),
    total_deletions: reqNumber(obj, "total_deletions", "ItemDiffResponse"),
    viewed_count: reqNumber(obj, "viewed_count", "ItemDiffResponse"),
  };
}

function decodeDiffContextSide(value: unknown, label: string): DiffContextSide {
  if (value === "old" || value === "new") {
    return value;
  }
  throw new Error(`Invalid DiffContextSide at ${label}`);
}

function decodeUnavailableReason(
  value: unknown,
  label: string,
): UnavailableReason {
  if (
    value === "local_repo_unset" ||
    value === "local_repo_missing" ||
    value === "not_git_repository" ||
    value === "missing_git_objects" ||
    value === "binary_file" ||
    value === "file_too_large" ||
    value === "side_unavailable" ||
    value === "missing_range_metadata" ||
    value === "invalid_revision" ||
    value === "git_command_failed"
  ) {
    return value;
  }
  throw new Error(`Invalid UnavailableReason at ${label}`);
}

function optUnavailableReason(
  obj: JsonRecord,
  key: string,
  label: string,
): UnavailableReason | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  return decodeUnavailableReason(v, `${label}.${key}`);
}

function decodeDiffContextLine(
  value: unknown,
  label: string,
): DiffContextLineDto {
  const obj = asRecord(value, label);
  return {
    line_number: reqNumber(obj, "line_number", label),
    content: reqString(obj, "content", label),
  };
}

export function decodeDiffContextResponse(value: unknown): DiffContextResponse {
  const obj = asRecord(value, "DiffContextResponse");
  return {
    available: reqBoolean(obj, "available", "DiffContextResponse"),
    item_id: reqString(obj, "item_id", "DiffContextResponse"),
    revision: reqString(obj, "revision", "DiffContextResponse"),
    file_path: reqString(obj, "file_path", "DiffContextResponse"),
    side: decodeDiffContextSide(obj.side, "DiffContextResponse.side"),
    start_line: reqNumber(obj, "start_line", "DiffContextResponse"),
    end_line: reqNumber(obj, "end_line", "DiffContextResponse"),
    has_more: reqBoolean(obj, "has_more", "DiffContextResponse"),
    lines: reqArray(
      obj.lines,
      "DiffContextResponse.lines",
      decodeDiffContextLine,
    ),
    unavailable_reason: optUnavailableReason(
      obj,
      "unavailable_reason",
      "DiffContextResponse",
    ),
    unavailable_message: optString(
      obj,
      "unavailable_message",
      "DiffContextResponse",
    ),
  };
}

function decodeRangeDiffEntryStatus(
  value: unknown,
  label: string,
): RangeDiffEntryStatus {
  if (
    value === "equal" ||
    value === "modified" ||
    value === "removed" ||
    value === "added"
  ) {
    return value;
  }
  throw new Error(`Invalid RangeDiffEntryStatus at ${label}`);
}

function decodeRangeDiffEntry(
  value: unknown,
  label: string,
): RangeDiffEntryDto {
  const obj = asRecord(value, label);
  return {
    old_index: optNumber(obj, "old_index", label),
    old_sha: optString(obj, "old_sha", label),
    new_index: optNumber(obj, "new_index", label),
    new_sha: optString(obj, "new_sha", label),
    status: decodeRangeDiffEntryStatus(obj.status, `${label}.status`),
    title: reqString(obj, "title", label),
    raw_diff: reqString(obj, "raw_diff", label),
  };
}

export function decodeRangeDiffResponse(value: unknown): RangeDiffResponse {
  const obj = asRecord(value, "RangeDiffResponse");
  return {
    available: reqBoolean(obj, "available", "RangeDiffResponse"),
    item_id: reqString(obj, "item_id", "RangeDiffResponse"),
    from_revision: reqString(obj, "from_revision", "RangeDiffResponse"),
    to_revision: reqString(obj, "to_revision", "RangeDiffResponse"),
    from_range: optString(obj, "from_range", "RangeDiffResponse"),
    to_range: optString(obj, "to_range", "RangeDiffResponse"),
    entries: reqArray(
      obj.entries,
      "RangeDiffResponse.entries",
      decodeRangeDiffEntry,
    ),
    raw_output: reqString(obj, "raw_output", "RangeDiffResponse"),
    unavailable_reason: optUnavailableReason(
      obj,
      "unavailable_reason",
      "RangeDiffResponse",
    ),
    unavailable_message: optString(
      obj,
      "unavailable_message",
      "RangeDiffResponse",
    ),
  };
}

export function decodeSetFileViewedResponse(
  value: unknown,
): SetFileViewedResponse {
  const obj = asRecord(value, "SetFileViewedResponse");
  return {
    item_id: reqString(obj, "item_id", "SetFileViewedResponse"),
    revision: reqString(obj, "revision", "SetFileViewedResponse"),
    file_path: reqString(obj, "file_path", "SetFileViewedResponse"),
    viewed: reqBoolean(obj, "viewed", "SetFileViewedResponse"),
    updated_at: reqNumber(obj, "updated_at", "SetFileViewedResponse"),
  };
}

export function decodeItemDiscussionResponse(
  value: unknown,
): ItemDiscussionResponse {
  const obj = asRecord(value, "ItemDiscussionResponse");
  return {
    item_id: reqString(obj, "item_id", "ItemDiscussionResponse"),
    protocol: decodeProtocolKind(
      obj.protocol,
      "ItemDiscussionResponse.protocol",
    ),
    messages: reqArray(
      obj.messages,
      "ItemDiscussionResponse.messages",
      decodeDiscussionMessage,
    ),
  };
}

export function decodeTriageMutationResponse(value: unknown): TriageMutationResponse {
  const obj = asRecord(value, "TriageMutationResponse");
  return {
    item: decodeInboxItemSummary(obj.item, "TriageMutationResponse.item"),
  };
}

export function decodeUpdateItemReadStateResponse(
  value: unknown,
): UpdateItemReadStateResponse {
  const obj = asRecord(value, "UpdateItemReadStateResponse");
  return {
    item_id: reqString(obj, "item_id", "UpdateItemReadStateResponse"),
    has_unread_updates: reqBoolean(
      obj,
      "has_unread_updates",
      "UpdateItemReadStateResponse",
    ),
    last_seen_updated_at: optNumber(
      obj,
      "last_seen_updated_at",
      "UpdateItemReadStateResponse",
    ),
  };
}

export function decodeRepository(value: unknown, label = "RepositoryDto"): RepositoryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    slug: reqString(obj, "slug", label),
    display_name: reqString(obj, "display_name", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    local_git_path: optString(obj, "local_git_path", label),
    managed: optBoolean(obj, "managed", label),
    mainline: optString(obj, "mainline", label),
    pinned_slot: optNumber(obj, "pinned_slot", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeRepositoryList(value: unknown): RepositoryDto[] {
  return reqArray(value, "RepositoryDto[]", decodeRepository);
}

export function decodeSubscription(
  value: unknown,
  label = "SubscriptionDto",
): SubscriptionDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    kind: decodeSubscriptionKind(obj.kind, `${label}.kind`),
    query: reqString(obj, "query", label),
    enabled: reqBoolean(obj, "enabled", label),
    last_synced_at: optNumber(obj, "last_synced_at", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeSubscriptionList(value: unknown): SubscriptionDto[] {
  return reqArray(value, "SubscriptionDto[]", decodeSubscription);
}

export function decodeSyncRunResult(value: unknown): SyncRunResultDto {
  const obj = asRecord(value, "SyncRunResultDto");
  return {
    repo_id: reqString(obj, "repo_id", "SyncRunResultDto"),
    subscription_id: optString(obj, "subscription_id", "SyncRunResultDto"),
    status: decodeSyncStatus(obj.status, "SyncRunResultDto.status"),
    items_touched: reqNumber(obj, "items_touched", "SyncRunResultDto"),
    records_processed: reqNumber(obj, "records_processed", "SyncRunResultDto"),
    error: optString(obj, "error", "SyncRunResultDto"),
    synced_at: reqNumber(obj, "synced_at", "SyncRunResultDto"),
  };
}

function decodeExportRepository(value: unknown, label: string): ExportRepositoryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    slug: reqString(obj, "slug", label),
    display_name: reqString(obj, "display_name", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    local_git_path: optString(obj, "local_git_path", label),
    pinned_slot: optNumber(obj, "pinned_slot", label),
  };
}

function decodeExportSubscription(value: unknown, label: string): ExportSubscriptionDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    kind: decodeSubscriptionKind(obj.kind, `${label}.kind`),
    query: reqString(obj, "query", label),
    enabled: reqBoolean(obj, "enabled", label),
    last_synced_at: optNumber(obj, "last_synced_at", label),
  };
}

function decodeExportDraft(value: unknown, label: string): ExportDraftDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    target_revision: optString(obj, "target_revision", label),
    target_message_id: optString(obj, "target_message_id", label),
    reply_to_addr: optString(obj, "reply_to_addr", label),
    subject: optString(obj, "subject", label),
    to_json: reqString(obj, "to_json", label),
    cc_json: reqString(obj, "cc_json", label),
    review_decision: optString(obj, "review_decision", label),
    body_text: reqString(obj, "body_text", label),
    quote_block:
      obj.quote_block === undefined || obj.quote_block === null
        ? ""
        : reqString(obj, "quote_block", label),
    manual_body:
      obj.manual_body === undefined || obj.manual_body === null
        ? ""
        : reqString(obj, "manual_body", label),
    closing_note:
      obj.closing_note === undefined || obj.closing_note === null
        ? ""
        : reqString(obj, "closing_note", label),
    inline_comments_json: reqString(obj, "inline_comments_json", label),
    dismissed_inline_ids:
      obj.dismissed_inline_ids === undefined || obj.dismissed_inline_ids === null
        ? []
        : reqStringArray(obj.dismissed_inline_ids, `${label}.dismissed_inline_ids`),
    trim_context: reqBoolean(obj, "trim_context", label),
    trailers_json: reqString(obj, "trailers_json", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportViewedFile(value: unknown, label: string): ExportViewedFileDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    file_path: reqString(obj, "file_path", label),
    viewed: reqBoolean(obj, "viewed", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportTriageOverride(
  value: unknown,
  label: string,
): ExportTriageOverrideDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    external_id: reqString(obj, "external_id", label),
    triage_state: decodeTriageState(obj.triage_state, `${label}.triage_state`),
    snooze_until: optNumber(obj, "snooze_until", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeExportRoleOverride(value: unknown, label: string): ExportRoleOverrideDto {
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    external_id: reqString(obj, "external_id", label),
    role: decodeItemRole(obj.role, `${label}.role`),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeBuildRecipeKind(value: unknown, label: string): BuildRecipeKind {
  if (
    value === "build" ||
    value === "test" ||
    value === "qemu" ||
    value === "lit" ||
    value === "twister" ||
    value === "custom"
  ) {
    return value;
  }
  throw new Error(`Invalid BuildRecipeKind at ${label}`);
}

function decodeVerificationRunStatus(
  value: unknown,
  label: string,
): VerificationRunStatus {
  if (
    value === "running" ||
    value === "passed" ||
    value === "failed" ||
    value === "cancelled" ||
    value === "error"
  ) {
    return value;
  }
  throw new Error(`Invalid VerificationRunStatus at ${label}`);
}

function decodeVerificationStepStatus(
  value: unknown,
  label: string,
): VerificationStepStatus {
  if (
    value === "pending" ||
    value === "running" ||
    value === "passed" ||
    value === "failed" ||
    value === "cancelled" ||
    value === "skipped" ||
    value === "error"
  ) {
    return value;
  }
  throw new Error(`Invalid VerificationStepStatus at ${label}`);
}

function decodeVerificationSource(
  value: unknown,
  label: string,
): VerificationSource {
  if (value === "daemon_recipe_runner" || value === "agent_mcp_note") {
    return value;
  }
  throw new Error(`Invalid VerificationSource at ${label}`);
}

function decodeBuildLogStream(value: unknown, label: string): BuildLogStream {
  if (value === "stdout" || value === "stderr") {
    return value;
  }
  throw new Error(`Invalid BuildLogStream at ${label}`);
}

function decodeWorktreeStatus(value: unknown, label: string): WorktreeStatus {
  if (
    value === "preparing" ||
    value === "ready" ||
    value === "error" ||
    value === "removing"
  ) {
    return value;
  }
  throw new Error(`Invalid WorktreeStatus at ${label}`);
}

function decodeStringRecord(
  value: unknown,
  label: string,
): Record<string, string> {
  const obj = asRecord(value, label);
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(obj)) {
    if (typeof v !== "string") {
      throw new Error(`Expected string at ${label}.${k}`);
    }
    out[k] = v;
  }
  return out;
}

function decodeBuildRecipeStep(
  value: unknown,
  label: string,
): BuildRecipeStepDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    name: reqString(obj, "name", label),
    program: reqString(obj, "program", label),
    args: reqArray(obj.args, `${label}.args`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    env: decodeStringRecord(obj.env ?? {}, `${label}.env`),
    timeout_secs: reqNumber(obj, "timeout_secs", label),
    continue_on_error: reqBoolean(obj, "continue_on_error", label),
  };
}

export function decodeBuildRecipe(
  value: unknown,
  label = "BuildRecipeDto",
): BuildRecipeDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    name: reqString(obj, "name", label),
    kind: decodeBuildRecipeKind(obj.kind, `${label}.kind`),
    steps: reqArray(obj.steps, `${label}.steps`, decodeBuildRecipeStep),
    enabled: reqBoolean(obj, "enabled", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeBuildRecipeList(value: unknown): BuildRecipeDto[] {
  return reqArray(value, "BuildRecipeDto[]", decodeBuildRecipe);
}

function decodeVerificationRunStep(
  value: unknown,
  label: string,
): VerificationRunStepDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    run_id: reqString(obj, "run_id", label),
    step_index: reqNumber(obj, "step_index", label),
    step_id: reqString(obj, "step_id", label),
    name: reqString(obj, "name", label),
    program: reqString(obj, "program", label),
    args: reqArray(obj.args, `${label}.args`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    status: decodeVerificationStepStatus(obj.status, `${label}.status`),
    exit_code: optNumber(obj, "exit_code", label),
    duration_ms: reqNumber(obj, "duration_ms", label),
    stdout: reqString(obj, "stdout", label),
    stderr: reqString(obj, "stderr", label),
    started_at: optNumber(obj, "started_at", label),
    completed_at: optNumber(obj, "completed_at", label),
  };
}

export function decodeVerificationRun(
  value: unknown,
  label = "VerificationRunDto",
): VerificationRunDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    recipe_id: optString(obj, "recipe_id", label),
    recipe_name: reqString(obj, "recipe_name", label),
    worktree_id: optString(obj, "worktree_id", label),
    worktree_path: reqString(obj, "worktree_path", label),
    revision: reqString(obj, "revision", label),
    git_head_sha: reqString(obj, "git_head_sha", label),
    worktree_tree_digest: reqString(obj, "worktree_tree_digest", label),
    post_tree_digest: optString(obj, "post_tree_digest", label),
    worktree_mutated_during_run:
      obj.worktree_mutated_during_run === undefined
        ? false
        : reqBoolean(obj, "worktree_mutated_during_run", label),
    current_tree_digest: optString(obj, "current_tree_digest", label),
    status: decodeVerificationRunStatus(obj.status, `${label}.status`),
    source: decodeVerificationSource(obj.source, `${label}.source`),
    started_at: reqNumber(obj, "started_at", label),
    completed_at: optNumber(obj, "completed_at", label),
    summary_text: reqString(obj, "summary_text", label),
    failure_attribution: optString(obj, "failure_attribution", label),
    tested_by_eligible: reqBoolean(obj, "tested_by_eligible", label),
    invalidation_reason: optString(obj, "invalidation_reason", label),
    steps: reqArray(obj.steps, `${label}.steps`, decodeVerificationRunStep),
  };
}

export function decodeBuildRunListResponse(value: unknown): BuildRunListResponse {
  const obj = asRecord(value, "BuildRunListResponse");
  return {
    runs: reqArray(obj.runs, "BuildRunListResponse.runs", decodeVerificationRun),
  };
}

export function decodeWorktree(
  value: unknown,
  label = "WorktreeDto",
): WorktreeDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    repo_id: reqString(obj, "repo_id", label),
    path: reqString(obj, "path", label),
    base_commit: reqString(obj, "base_commit", label),
    applied_revision: reqString(obj, "applied_revision", label),
    status: decodeWorktreeStatus(obj.status, `${label}.status`),
    disk_bytes: reqNumber(obj, "disk_bytes", label),
    active_leases: reqNumber(obj, "active_leases", label),
    last_used_at: reqNumber(obj, "last_used_at", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeWorktreeDiskSummary(
  value: unknown,
  label: string,
): WorktreeDiskSummaryDto {
  const obj = asRecord(value, label);
  return {
    worktree_count: reqNumber(obj, "worktree_count", label),
    total_disk_bytes: reqNumber(obj, "total_disk_bytes", label),
  };
}

export function decodeWorktreeListResponse(value: unknown): WorktreeListResponse {
  const obj = asRecord(value, "WorktreeListResponse");
  return {
    worktrees: reqArray(obj.worktrees, "WorktreeListResponse.worktrees", decodeWorktree),
    disk_summary: decodeWorktreeDiskSummary(
      obj.disk_summary,
      "WorktreeListResponse.disk_summary",
    ),
  };
}

function decodeExportBuildRecipe(value: unknown, label: string): ExportBuildRecipeDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    repo_id: reqString(obj, "repo_id", label),
    name: reqString(obj, "name", label),
    kind: decodeBuildRecipeKind(obj.kind, `${label}.kind`),
    command: reqString(obj, "command", label),
    steps: reqArray(obj.steps, `${label}.steps`, decodeBuildRecipeStep),
    enabled: reqBoolean(obj, "enabled", label),
  };
}

function decodeEnsembleRunStatus(
  value: unknown,
  label: string,
): EnsembleRunStatus {
  if (
    value === "running" ||
    value === "completed" ||
    value === "partial" ||
    value === "failed" ||
    value === "cancelled"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleRunStatus at ${label}`);
}

function decodeEnsembleProviderStatus(
  value: unknown,
  label: string,
): EnsembleProviderStatus {
  if (
    value === "completed" ||
    value === "timed_out" ||
    value === "failed" ||
    value === "cancelled"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleProviderStatus at ${label}`);
}

function decodeEnsembleFindingCategory(
  value: unknown,
  label: string,
): EnsembleFindingCategory {
  if (
    value === "security" ||
    value === "correctness" ||
    value === "concurrency" ||
    value === "performance" ||
    value === "error_handling" ||
    value === "api_contract" ||
    value === "maintainability" ||
    value === "style"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleFindingCategory at ${label}`);
}

function decodeEnsembleFindingSeverity(
  value: unknown,
  label: string,
): EnsembleFindingSeverity {
  if (
    value === "critical" ||
    value === "high" ||
    value === "medium" ||
    value === "low" ||
    value === "info"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleFindingSeverity at ${label}`);
}

function decodeEnsembleStance(value: unknown, label: string): EnsembleStance {
  if (
    value === "defect" ||
    value === "intentional" ||
    value === "safe" ||
    value === "needs_human_verification" ||
    value === "style_suggestion"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleStance at ${label}`);
}

function decodeEnsembleClusterKind(
  value: unknown,
  label: string,
): EnsembleClusterKind {
  if (
    value === "consensus" ||
    value === "disagreement" ||
    value === "single_provider"
  ) {
    return value;
  }
  throw new Error(`Invalid EnsembleClusterKind at ${label}`);
}

function decodeEnsembleFinding(
  value: unknown,
  label: string,
): EnsembleFindingDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    provider: reqString(obj, "provider", label),
    file_path: reqString(obj, "file_path", label),
    hunk_index: reqNumber(obj, "hunk_index", label),
    start_line: reqNumber(obj, "start_line", label),
    end_line: reqNumber(obj, "end_line", label),
    category: decodeEnsembleFindingCategory(obj.category, `${label}.category`),
    severity: decodeEnsembleFindingSeverity(obj.severity, `${label}.severity`),
    stance: decodeEnsembleStance(obj.stance, `${label}.stance`),
    title: reqString(obj, "title", label),
    rationale: reqString(obj, "rationale", label),
    evidence_snippet: optString(obj, "evidence_snippet", label),
    evidence_symbol: optString(obj, "evidence_symbol", label),
    suggested_patch: optString(obj, "suggested_patch", label),
    raw_category: optString(obj, "raw_category", label),
    raw_severity: optString(obj, "raw_severity", label),
  };
}

function decodeEnsembleProviderAttribution(
  value: unknown,
  label: string,
): EnsembleProviderAttributionDto {
  const obj = asRecord(value, label);
  return {
    provider: reqString(obj, "provider", label),
    finding_id: reqString(obj, "finding_id", label),
    category: decodeEnsembleFindingCategory(obj.category, `${label}.category`),
    severity: decodeEnsembleFindingSeverity(obj.severity, `${label}.severity`),
    stance: decodeEnsembleStance(obj.stance, `${label}.stance`),
    rationale: reqString(obj, "rationale", label),
    evidence_snippet: optString(obj, "evidence_snippet", label),
    evidence_symbol: optString(obj, "evidence_symbol", label),
    has_evidence: reqBoolean(obj, "has_evidence", label),
  };
}

function decodeEnsembleStanceGroup(
  value: unknown,
  label: string,
): EnsembleStanceGroupDto {
  const obj = asRecord(value, label);
  return {
    stance: decodeEnsembleStance(obj.stance, `${label}.stance`),
    providers: reqArray(obj.providers, `${label}.providers`, decodeStringItem),
    attributions: reqArray(
      obj.attributions,
      `${label}.attributions`,
      decodeEnsembleProviderAttribution,
    ),
  };
}

function decodeEnsembleCluster(
  value: unknown,
  label: string,
): EnsembleClusterDto {
  const obj = asRecord(value, label);
  const dominantRaw = obj.dominant_stance;
  return {
    cluster_id: reqString(obj, "cluster_id", label),
    file_path: reqString(obj, "file_path", label),
    hunk_index: reqNumber(obj, "hunk_index", label),
    start_line: reqNumber(obj, "start_line", label),
    end_line: reqNumber(obj, "end_line", label),
    kind: decodeEnsembleClusterKind(obj.kind, `${label}.kind`),
    category: decodeEnsembleFindingCategory(obj.category, `${label}.category`),
    severity: decodeEnsembleFindingSeverity(obj.severity, `${label}.severity`),
    dominant_stance:
      dominantRaw === undefined || dominantRaw === null
        ? undefined
        : decodeEnsembleStance(dominantRaw, `${label}.dominant_stance`),
    agreeing_providers: reqArray(
      obj.agreeing_providers,
      `${label}.agreeing_providers`,
      decodeStringItem,
    ),
    opposing_stances: reqArray(
      obj.opposing_stances,
      `${label}.opposing_stances`,
      decodeEnsembleStanceGroup,
    ),
    attributions: reqArray(
      obj.attributions,
      `${label}.attributions`,
      decodeEnsembleProviderAttribution,
    ),
    findings: reqArray(obj.findings, `${label}.findings`, decodeEnsembleFinding),
    priority_rank: reqNumber(obj, "priority_rank", label),
    confidence_bps: reqNumber(obj, "confidence_bps", label),
    is_low_signal_noise: reqBoolean(obj, "is_low_signal_noise", label),
    adjudication_summary: reqString(obj, "adjudication_summary", label),
    adjudicator: reqString(obj, "adjudicator", label),
  };
}

function decodeEnsembleProviderOutcome(
  value: unknown,
  label: string,
): EnsembleProviderOutcomeDto {
  const obj = asRecord(value, label);
  return {
    provider: reqString(obj, "provider", label),
    status: decodeEnsembleProviderStatus(obj.status, `${label}.status`),
    duration_ms: reqNumber(obj, "duration_ms", label),
    finding_count: reqNumber(obj, "finding_count", label),
    error: optString(obj, "error", label),
  };
}

function decodeEnsembleDiffTruncation(
  value: unknown,
  label: string,
): EnsembleDiffTruncationDto {
  const obj = asRecord(value, label);
  return {
    truncated: reqBoolean(obj, "truncated", label),
    included_bytes: reqNumber(obj, "included_bytes", label),
    total_bytes: reqNumber(obj, "total_bytes", label),
    omitted_file_count: reqNumber(obj, "omitted_file_count", label),
    omitted_files:
      obj.omitted_files === undefined || obj.omitted_files === null
        ? []
        : reqArray(obj.omitted_files, `${label}.omitted_files`, decodeStringItem),
  };
}

function decodeEnsembleRunResult(
  value: unknown,
  label: string,
): EnsembleRunResultDto {
  const obj = asRecord(value, label);
  const diffTruncationRaw = obj.diff_truncation;
  return {
    run_id: reqString(obj, "run_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    partial_degradation: reqBoolean(obj, "partial_degradation", label),
    provider_outcomes: reqArray(
      obj.provider_outcomes,
      `${label}.provider_outcomes`,
      decodeEnsembleProviderOutcome,
    ),
    clusters: reqArray(obj.clusters, `${label}.clusters`, decodeEnsembleCluster),
    consensus_count: reqNumber(obj, "consensus_count", label),
    disagreement_count: reqNumber(obj, "disagreement_count", label),
    single_provider_count: reqNumber(obj, "single_provider_count", label),
    low_signal_noise_count: reqNumber(obj, "low_signal_noise_count", label),
    raw_finding_count: reqNumber(obj, "raw_finding_count", label),
    diff_truncation:
      diffTruncationRaw === undefined || diffTruncationRaw === null
        ? undefined
        : decodeEnsembleDiffTruncation(
            diffTruncationRaw,
            `${label}.diff_truncation`,
          ),
  };
}

export function decodeEnsembleRunRecord(
  value: unknown,
  label = "EnsembleRunRecordDto",
): EnsembleRunRecordDto {
  const obj = asRecord(value, label);
  const resultRaw = obj.result;
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    status: decodeEnsembleRunStatus(obj.status, `${label}.status`),
    providers: reqArray(obj.providers, `${label}.providers`, decodeStringItem),
    result:
      resultRaw === undefined || resultRaw === null
        ? undefined
        : decodeEnsembleRunResult(resultRaw, `${label}.result`),
    error_message: optString(obj, "error_message", label),
    created_at: reqNumber(obj, "created_at", label),
    completed_at: optNumber(obj, "completed_at", label),
  };
}

export function decodeEnsembleRunListResponse(
  value: unknown,
): EnsembleRunListResponse {
  const obj = asRecord(value, "EnsembleRunListResponse");
  return {
    item_id: reqString(obj, "item_id", "EnsembleRunListResponse"),
    revision: optString(obj, "revision", "EnsembleRunListResponse"),
    runs: reqArray(obj.runs, "EnsembleRunListResponse.runs", decodeEnsembleRunRecord),
  };
}

export function decodeCancelEnsembleRunResponse(
  value: unknown,
): CancelEnsembleRunResponse {
  const obj = asRecord(value, "CancelEnsembleRunResponse");
  return {
    run_id: reqString(obj, "run_id", "CancelEnsembleRunResponse"),
    item_id: reqString(obj, "item_id", "CancelEnsembleRunResponse"),
    status: decodeEnsembleRunStatus(obj.status, "CancelEnsembleRunResponse.status"),
    cancelled: reqBoolean(obj, "cancelled", "CancelEnsembleRunResponse"),
  };
}

function decodeEnsembleClusterDecisionKind(
  value: unknown,
  label: string,
): EnsembleClusterDecisionKind {
  if (value === "adopt" || value === "return") {
    return value;
  }
  throw new Error(`Invalid EnsembleClusterDecisionKind at ${label}`);
}

export function decodeEnsembleClusterDecisionResponse(
  value: unknown,
): EnsembleClusterDecisionResponse {
  const obj = asRecord(value, "EnsembleClusterDecisionResponse");
  const stanceRaw = obj.stance;
  return {
    audit_id: reqNumber(obj, "audit_id", "EnsembleClusterDecisionResponse"),
    run_id: reqString(obj, "run_id", "EnsembleClusterDecisionResponse"),
    cluster_id: reqString(obj, "cluster_id", "EnsembleClusterDecisionResponse"),
    decision: decodeEnsembleClusterDecisionKind(
      obj.decision,
      "EnsembleClusterDecisionResponse.decision",
    ),
    stance:
      stanceRaw === undefined || stanceRaw === null
        ? undefined
        : decodeEnsembleStance(stanceRaw, "EnsembleClusterDecisionResponse.stance"),
    recorded_at: reqNumber(obj, "recorded_at", "EnsembleClusterDecisionResponse"),
  };
}

export function decodeStateExport(value: unknown): StateExportDto {
  const obj = asRecord(value, "StateExportDto");
  return {
    schema_version: reqNumber(obj, "schema_version", "StateExportDto"),
    repositories: reqArray(
      obj.repositories,
      "StateExportDto.repositories",
      decodeExportRepository,
    ),
    subscriptions: reqArray(
      obj.subscriptions,
      "StateExportDto.subscriptions",
      decodeExportSubscription,
    ),
    drafts: reqArray(obj.drafts, "StateExportDto.drafts", decodeExportDraft),
    viewed_files: reqArray(
      obj.viewed_files,
      "StateExportDto.viewed_files",
      decodeExportViewedFile,
    ),
    triage_overrides: reqArray(
      obj.triage_overrides,
      "StateExportDto.triage_overrides",
      decodeExportTriageOverride,
    ),
    role_overrides: reqArray(
      obj.role_overrides,
      "StateExportDto.role_overrides",
      decodeExportRoleOverride,
    ),
    build_recipes: reqArray(
      obj.build_recipes,
      "StateExportDto.build_recipes",
      decodeExportBuildRecipe,
    ),
  };
}

function decodeAgentContextAttachment(
  value: unknown,
  label: string,
): AgentContextAttachment {
  if (
    value === "current_diff" ||
    value === "worktree_logs" ||
    value === "inter_version_diff" ||
    value === "repo_symbol_index"
  ) {
    return value;
  }
  throw new Error(`Invalid AgentContextAttachment at ${label}`);
}

function decodeAgentProviderChoice(
  value: unknown,
  label: string,
): AgentProviderChoice {
  if (
    value === "codex" ||
    value === "omp" ||
    value === "agy" ||
    value === "generic_acp" ||
    value === "ensemble"
  ) {
    return value;
  }
  throw new Error(`Invalid AgentProviderChoice at ${label}`);
}

function decodeProviderKind(value: unknown, label: string): ProviderKind {
  if (
    value === "codex" ||
    value === "omp" ||
    value === "agy" ||
    value === "generic_acp"
  ) {
    return value;
  }
  throw new Error(`Invalid ProviderKind at ${label}`);
}

function decodeProviderAuthState(
  value: unknown,
  label: string,
): ProviderAuthState {
  if (
    value === "authenticated" ||
    value === "unauthenticated" ||
    value === "unknown"
  ) {
    return value;
  }
  throw new Error(`Invalid ProviderAuthState at ${label}`);
}

function decodeProviderStatus(
  value: unknown,
  label: string,
): ProviderStatusDto {
  const obj = asRecord(value, label);
  return {
    kind: decodeProviderKind(obj.kind, `${label}.kind`),
    display_name: reqString(obj, "display_name", label),
    executable: reqString(obj, "executable", label),
    installed: reqBoolean(obj, "installed", label),
    resolved_path: optString(obj, "resolved_path", label),
    version: optString(obj, "version", label),
    auth_state: decodeProviderAuthState(obj.auth_state, `${label}.auth_state`),
    auth_hint: optString(obj, "auth_hint", label),
    acp_capable: reqBoolean(obj, "acp_capable", label),
    detail: optString(obj, "detail", label),
  };
}

function decodeModel(value: unknown, path: string) {
  const model = asRecord(value, path);
  return {
    id: reqString(model, "id", path),
    name: reqString(model, "name", path),
    efforts: reqStringArray(model.efforts, path + ".efforts"),
    default_effort: reqString(model, "default_effort", path),
  };
}

function decodeSelection(value: unknown, path: string) {
  const model = asRecord(value, path);
  return { model: reqString(model, "model", path), reasoning_effort: reqString(model, "reasoning_effort", path) };
}

export function decodePreferences(value: unknown): ProviderPreferences {
  const obj = asRecord(value, "preferences");
  const models: ProviderPreferences["models"] = {};
  for (const [key, selection] of Object.entries(asRecord(obj.models, "models"))) {
    models[decodeProviderKind(key, "models")] = decodeSelection(selection, key);
  }
  return {
    primary: decodeProviderKind(obj.primary, "primary"),
    disabled: reqArray(obj.disabled, "disabled", decodeProviderKind),
    models,
  };
}

export function decodeProbe(value: unknown): ProviderProbeResult {
  const obj = asRecord(value, "probe");
  return {
    models: reqArray(obj.models, "models", decodeModel),
    current: obj.current == null ? null : decodeSelection(obj.current, "current"),
    reply: optString(obj,"reply","probe") ?? null,
  };
}

export function decodeAgentProvidersResponse(
  value: unknown,
): AgentProvidersResponse {
  const label = "AgentProvidersResponse";
  const obj = asRecord(value, label);
  return {
    providers: reqArray(obj.providers, `${label}.providers`, decodeProviderStatus),
    preferences: obj.preferences ? decodePreferences(obj.preferences) : undefined,
    codex_models: reqArray(obj.codex_models ?? [], label + ".codex_models", decodeModel),
  };
}

function decodeAgentRunStatus(value: unknown, label: string): AgentRunStatus {
  if (
    value === "pending" ||
    value === "running" ||
    value === "completed" ||
    value === "cancelled" ||
    value === "failed"
  ) {
    return value;
  }
  throw new Error(`Invalid AgentRunStatus at ${label}`);
}

function decodeAgentReviewSide(value: unknown, label: string): AgentReviewSide {
  if (value === "old" || value === "new") {
    return value;
  }
  throw new Error(`Invalid AgentReviewSide at ${label}`);
}

function decodeAgentReviewSeverity(
  value: unknown,
  label: string,
): AgentReviewSeverity {
  if (value === "high" || value === "medium" || value === "note") {
    return value;
  }
  throw new Error(`Invalid AgentReviewSeverity at ${label}`);
}

function decodeAgentSuggestionStatus(
  value: unknown,
  label: string,
): AgentSuggestionStatus {
  if (value === "open" || value === "submitted" || value === "adopted" || value === "dismissed") {
    return value;
  }
  throw new Error(`Invalid AgentSuggestionStatus at ${label}`);
}

function decodeAgentSuggestionDecision(
  value: unknown,
  label: string,
): AgentSuggestionDecision {
  if (value === "adopt" || value === "dismiss" || value === "restore") {
    return value;
  }
  throw new Error(`Invalid AgentSuggestionDecision at ${label}`);
}

function decodeTranslateTargetKind(
  value: unknown,
  label: string,
): TranslateTargetKind {
  if (value === "mailing_list72_col" || value === "github_pr_summary") {
    return value;
  }
  throw new Error(`Invalid TranslateTargetKind at ${label}`);
}

function decodeAgentReviewComment(
  value: unknown,
  label = "AgentReviewCommentDto",
): AgentReviewCommentDto {
  const obj = asRecord(value, label);
  return {
    suggestion_id: reqString(obj, "suggestion_id", label),
    session_id: reqString(obj, "session_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    file_path: reqString(obj, "file_path", label),
    line_start: reqNumber(obj, "line_start", label),
    line_end: reqNumber(obj, "line_end", label),
    side: decodeAgentReviewSide(obj.side, `${label}.side`),
    severity: decodeAgentReviewSeverity(obj.severity, `${label}.severity`),
    category: reqString(obj, "category", label),
    title: reqString(obj, "title", label),
    body: reqString(obj, "body", label),
    suggested_comment: reqString(obj, "suggested_comment", label),
    provider: reqString(obj, "provider", label),
    evidence_snippet: reqString(obj, "evidence_snippet", label),
    status: decodeAgentSuggestionStatus(obj.status, `${label}.status`),
    decision_note: optString(obj, "decision_note", label),
    submitted_url: optString(obj, "submitted_url", label),
    submitted_body: optString(obj, "submitted_body", label),
    submitted_author: optString(obj, "submitted_author", label),
    submitted_at: optNumber(obj, "submitted_at", label),
    created_at: reqNumber(obj, "created_at", label),
  };
}

function decodeAgentBuildNote(
  value: unknown,
  label = "AgentBuildNoteDto",
): AgentBuildNoteDto {
  const obj = asRecord(value, label);
  return {
    note_id: reqString(obj, "note_id", label),
    session_id: reqString(obj, "session_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    summary: reqString(obj, "summary", label),
    command: reqString(obj, "command", label),
    exit_code: optNumber(obj, "exit_code", label),
    notes: reqString(obj, "notes", label),
    provider: reqString(obj, "provider", label),
    source: reqString(obj, "source", label),
    // Never allow a malformed payload to self-attest Tested-by eligibility.
    tested_by_eligible: (() => {
      const eligible = reqBoolean(obj, "tested_by_eligible", label);
      if (eligible) {
        throw new Error(
          `Expected tested_by_eligible to be false at ${label}.tested_by_eligible`,
        );
      }
      return false;
    })(),
    created_at: reqNumber(obj, "created_at", label),
  };
}

export function decodeAgentRun(
  value: unknown,
  label = "AgentRunDto",
): AgentRunDto {
  const obj = asRecord(value, label);
  const selection = obj.model_selection == null ? undefined : asRecord(obj.model_selection, `${label}.model_selection`);
  return {
    model_selection: selection && {
      model: reqString(selection, "model", label),
      reasoning_effort: reqString(selection, "reasoning_effort", label),
    },
    run_id: reqString(obj, "run_id", label),
    session_id: reqString(obj, "session_id", label),
    item_id: reqString(obj, "item_id", label),
    revision: reqString(obj, "revision", label),
    provider: decodeAgentProviderChoice(obj.provider, `${label}.provider`),
    contexts: reqArray(
      obj.contexts,
      `${label}.contexts`,
      decodeAgentContextAttachment,
    ),
    prompt: reqString(obj, "prompt", label),
    status: decodeAgentRunStatus(obj.status, `${label}.status`),
    stage: reqString(obj, "stage", label),
    progress_message: reqString(obj, "progress_message", label),
    token_usage: obj.token_usage == null ? undefined : reqArray(obj.token_usage, `${label}.token_usage`, decodeSample),
    review_steps: optStringArray(obj, "review_steps", label),
    session_mode: optString(obj, "session_mode", label),
    parent_run_id: optString(obj, "parent_run_id", label),
    activity: optStringArray(obj, "activity", label),
    timeline_truncated: optBoolean(obj, "timeline_truncated", label),
    timeline: obj.timeline == null ? undefined : reqArray(obj.timeline, `${label}.timeline`, (value, path) => {
      const action = asRecord(value, path);
      return {
        kind: reqString(action, "kind", path),
        tool: reqString(action, "tool", path),
        status: reqString(action, "status", path),
        duration_ms: optNumber(action, "duration_ms", path) ?? null,
        exit_code: optNumber(action, "exit_code", path) ?? null,
        diagnostic: optString(action, "diagnostic", path) ?? null,
      };
    }),
    response: optString(obj, "response", label),
    worktree_path: optString(obj, "worktree_path", label),
    error: optString(obj, "error", label),
    started_at: reqNumber(obj, "started_at", label),
    completed_at: optNumber(obj, "completed_at", label),
  };
}

export function decodeAgentSuggestionsResponse(
  value: unknown,
): AgentSuggestionsResponse {
  const obj = asRecord(value, "AgentSuggestionsResponse");
  return {
    item_id: reqString(obj, "item_id", "AgentSuggestionsResponse"),
    revision: reqString(obj, "revision", "AgentSuggestionsResponse"),
    comments: reqArray(
      obj.comments,
      "AgentSuggestionsResponse.comments",
      decodeAgentReviewComment,
    ),
    build_notes: reqArray(
      obj.build_notes,
      "AgentSuggestionsResponse.build_notes",
      decodeAgentBuildNote,
    ),
    active_runs: reqArray(
      obj.active_runs,
      "AgentSuggestionsResponse.active_runs",
      decodeAgentRun,
    ),
  };
}

export function decodeUpdateAgentSuggestionResponse(
  value: unknown,
): UpdateAgentSuggestionResponse {
  const obj = asRecord(value, "UpdateAgentSuggestionResponse");
  return {
    suggestion_id: reqString(obj, "suggestion_id", "UpdateAgentSuggestionResponse"),
    item_id: reqString(obj, "item_id", "UpdateAgentSuggestionResponse"),
    revision: reqString(obj, "revision", "UpdateAgentSuggestionResponse"),
    decision: decodeAgentSuggestionDecision(
      obj.decision,
      "UpdateAgentSuggestionResponse.decision",
    ),
    status: decodeAgentSuggestionStatus(
      obj.status,
      "UpdateAgentSuggestionResponse.status",
    ),
    audit_id: reqNumber(obj, "audit_id", "UpdateAgentSuggestionResponse"),
    updated_at: reqNumber(obj, "updated_at", "UpdateAgentSuggestionResponse"),
  };
}

export function decodeTranslateDraftResponse(
  value: unknown,
): TranslateDraftResponse {
  const obj = asRecord(value, "TranslateDraftResponse");
  const warningsRaw = obj.warnings;
  const warnings =
    warningsRaw === undefined
      ? []
      : reqArray(warningsRaw, "TranslateDraftResponse.warnings", (item, lbl) => {
          if (typeof item !== "string") {
            throw new Error(`Expected string at ${lbl}`);
          }
          return item;
        });
  return {
    item_id: reqString(obj, "item_id", "TranslateDraftResponse"),
    target: decodeTranslateTargetKind(obj.target, "TranslateDraftResponse.target"),
    provider: reqString(obj, "provider", "TranslateDraftResponse"),
    suggested_text: reqString(obj, "suggested_text", "TranslateDraftResponse"),
    used_fallback: reqBoolean(obj, "used_fallback", "TranslateDraftResponse"),
    stripped_forbidden_trailers: reqBoolean(
      obj,
      "stripped_forbidden_trailers",
      "TranslateDraftResponse",
    ),
    warnings,
  };
}

/**
 * Strictly validates an incoming WebSocket JSON frame against `WsServerEvent`.
 * Returns `null` for malformed or unexpected payloads so invalid frames never
 * crash the UI.
 */
export function decodeWsServerEvent(value: unknown): WsServerEvent | null {
  try {
    const obj = asRecord(value, "WsServerEvent");
    const type = obj.type;
    const payload = asRecord(obj.payload, "WsServerEvent.payload");

    switch (type) {
      case "ready":
        return {
          type,
          payload: {
            version: reqString(payload, "version", "ready.payload"),
            api_version: reqString(payload, "api_version", "ready.payload"),
          },
        };
      case "pong":
        return {
          type,
          payload: {
            nonce: optString(payload, "nonce", "pong.payload"),
          },
        };
      case "triage_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "triage_updated.payload"),
            repo_id: reqString(payload, "repo_id", "triage_updated.payload"),
            triage_state: decodeTriageState(
              payload.triage_state,
              "triage_updated.payload.triage_state",
            ),
            snooze_until: optNumber(payload, "snooze_until", "triage_updated.payload"),
            updated_at: reqNumber(payload, "updated_at", "triage_updated.payload"),
          },
        };
      case "role_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "role_updated.payload"),
            repo_id: reqString(payload, "repo_id", "role_updated.payload"),
            role: decodeItemRole(payload.role, "role_updated.payload.role"),
            updated_at: reqNumber(payload, "updated_at", "role_updated.payload"),
          },
        };
      case "file_viewed_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "file_viewed_updated.payload"),
            repo_id: reqString(payload, "repo_id", "file_viewed_updated.payload"),
            revision: reqString(payload, "revision", "file_viewed_updated.payload"),
            file_path: reqString(payload, "file_path", "file_viewed_updated.payload"),
            viewed: reqBoolean(payload, "viewed", "file_viewed_updated.payload"),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "file_viewed_updated.payload",
            ),
          },
        };
      case "pr_refreshed":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "pr_refreshed.payload"),
            item_id: optString(payload, "item_id", "pr_refreshed.payload"),
          },
        };
      case "repo_updated":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "repo_updated.payload"),
            action: reqString(payload, "action", "repo_updated.payload"),
          },
        };
      case "subscription_updated":
        return {
          type,
          payload: {
            subscription_id: reqString(
              payload,
              "subscription_id",
              "subscription_updated.payload",
            ),
            repo_id: reqString(payload, "repo_id", "subscription_updated.payload"),
            action: reqString(payload, "action", "subscription_updated.payload"),
          },
        };
      case "sync_progress":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "sync_progress.payload"),
            subscription_id: optString(
              payload,
              "subscription_id",
              "sync_progress.payload",
            ),
            completed: optNumber(payload, "completed", "sync_progress.payload"),
            total: optNumber(payload, "total", "sync_progress.payload"),
            stage: reqString(payload, "stage", "sync_progress.payload"),
            message: reqString(payload, "message", "sync_progress.payload"),
          },
        };
      case "sync_completed":
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "sync_completed.payload"),
            subscription_id: optString(
              payload,
              "subscription_id",
              "sync_completed.payload",
            ),
            status: decodeSyncStatus(payload.status, "sync_completed.payload.status"),
            items_touched: reqNumber(
              payload,
              "items_touched",
              "sync_completed.payload",
            ),
            error: optString(payload, "error", "sync_completed.payload"),
            synced_at: reqNumber(payload, "synced_at", "sync_completed.payload"),
          },
        };
      case "build_run_updated":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "build_run_updated.payload"),
            item_id: reqString(payload, "item_id", "build_run_updated.payload"),
            repo_id: reqString(payload, "repo_id", "build_run_updated.payload"),
            recipe_name: reqString(
              payload,
              "recipe_name",
              "build_run_updated.payload",
            ),
            status: decodeVerificationRunStatus(
              payload.status,
              "build_run_updated.payload.status",
            ),
            summary_text: reqString(
              payload,
              "summary_text",
              "build_run_updated.payload",
            ),
            tested_by_eligible: reqBoolean(
              payload,
              "tested_by_eligible",
              "build_run_updated.payload",
            ),
            invalidation_reason: optString(
              payload,
              "invalidation_reason",
              "build_run_updated.payload",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "build_run_updated.payload",
            ),
          },
        };
      case "build_step_log":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "build_step_log.payload"),
            item_id: reqString(payload, "item_id", "build_step_log.payload"),
            step_index: reqNumber(payload, "step_index", "build_step_log.payload"),
            step_id: reqString(payload, "step_id", "build_step_log.payload"),
            status: decodeVerificationStepStatus(
              payload.status,
              "build_step_log.payload.status",
            ),
            stream: decodeBuildLogStream(
              payload.stream,
              "build_step_log.payload.stream",
            ),
            chunk: reqString(payload, "chunk", "build_step_log.payload"),
            timestamp: reqNumber(payload, "timestamp", "build_step_log.payload"),
          },
        };
      case "agent_run_progress":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "agent_run_progress.payload"),
            session_id: reqString(
              payload,
              "session_id",
              "agent_run_progress.payload",
            ),
            item_id: reqString(payload, "item_id", "agent_run_progress.payload"),
            revision: reqString(
              payload,
              "revision",
              "agent_run_progress.payload",
            ),
            provider: decodeAgentProviderChoice(
              payload.provider,
              "agent_run_progress.payload.provider",
            ),
            stage: reqString(payload, "stage", "agent_run_progress.payload"),
            message: reqString(payload, "message", "agent_run_progress.payload"),
          },
        };
      case "agent_review_comment_emitted":
        return {
          type,
          payload: {
            comment: decodeAgentReviewComment(
              payload.comment,
              "agent_review_comment_emitted.payload.comment",
            ),
          },
        };
      case "agent_build_note_reported":
        return {
          type,
          payload: {
            note: decodeAgentBuildNote(
              payload.note,
              "agent_build_note_reported.payload.note",
            ),
          },
        };
      case "agent_run_completed":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "agent_run_completed.payload"),
            session_id: reqString(
              payload,
              "session_id",
              "agent_run_completed.payload",
            ),
            item_id: reqString(
              payload,
              "item_id",
              "agent_run_completed.payload",
            ),
            revision: reqString(
              payload,
              "revision",
              "agent_run_completed.payload",
            ),
            provider: decodeAgentProviderChoice(
              payload.provider,
              "agent_run_completed.payload.provider",
            ),
            status: decodeAgentRunStatus(
              payload.status,
              "agent_run_completed.payload.status",
            ),
            error: optString(payload, "error", "agent_run_completed.payload"),
            completed_at: reqNumber(
              payload,
              "completed_at",
              "agent_run_completed.payload",
            ),
          },
        };
      case "ensemble_run_updated":
        return {
          type,
          payload: {
            run_id: reqString(payload, "run_id", "ensemble_run_updated.payload"),
            item_id: reqString(payload, "item_id", "ensemble_run_updated.payload"),
            revision: reqString(payload, "revision", "ensemble_run_updated.payload"),
            status: decodeEnsembleRunStatus(
              payload.status,
              "ensemble_run_updated.payload.status",
            ),
            error_message: optString(
              payload,
              "error_message",
              "ensemble_run_updated.payload",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "ensemble_run_updated.payload",
            ),
          },
        };
      case "outbound_mail_updated":
        return {
          type,
          payload: {
            item_id: reqString(payload, "item_id", "outbound_mail_updated.payload"),
            delivery_id: reqString(
              payload,
              "delivery_id",
              "outbound_mail_updated.payload",
            ),
            status: decodeOutboundMailDeliveryStatus(
              payload.status,
              "outbound_mail_updated.payload.status",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "outbound_mail_updated.payload",
            ),
          },
        };
      case "github_review_submitted":
        return {
          type,
          payload: {
            item_id: reqString(
              payload,
              "item_id",
              "github_review_submitted.payload",
            ),
            submission_id: reqString(
              payload,
              "submission_id",
              "github_review_submitted.payload",
            ),
            status: decodeGithubReviewSubmissionStatus(
              payload.status,
              "github_review_submitted.payload.status",
            ),
            updated_at: reqNumber(
              payload,
              "updated_at",
              "github_review_submitted.payload",
            ),
          },
        };
      case "workbench_changed": {
        const kinds = reqArray<WorkbenchChangeKind>(
          payload.kinds,
          "workbench_changed.payload.kinds",
          (item, itemLabel): WorkbenchChangeKind => {
            if (item === "tree" || item === "content" || item === "git") {
              return item;
            }
            throw new Error(`Invalid ${itemLabel}`);
          },
        );
        const paths = reqArray<string>(
          payload.paths,
          "workbench_changed.payload.paths",
          (item, itemLabel): string => {
            if (typeof item === "string") {
              return item;
            }
            throw new Error(`Invalid ${itemLabel}`);
          },
        );
        return {
          type,
          payload: {
            repo_id: reqString(payload, "repo_id", "workbench_changed.payload"),
            checkout: reqString(payload, "checkout", "workbench_changed.payload"),
            kinds,
            paths,
          },
        };
      }
      case "error":
        return {
          type,
          payload: {
            code: reqString(payload, "code", "error.payload"),
            message: reqString(payload, "message", "error.payload"),
          },
        };
      default:
        return null;
    }
  } catch {
    return null;
  }
}

/**
 * Strictly validates an incoming PTY WebSocket JSON frame against `PtyServerFrame`.
 * Returns `null` for malformed or unexpected payloads so invalid frames never
 * crash the embedded terminal.
 */
export function decodePtyServerFrame(value: unknown): PtyServerFrame | null {
  try {
    const obj = asRecord(value, "PtyServerFrame");
    const type = obj.type;
    const payload = asRecord(obj.payload, "PtyServerFrame.payload");

    switch (type) {
      case "ready":
        return {
          type,
          payload: {
            session_id: reqString(payload, "session_id", "ready.payload"),
            cwd: reqString(payload, "cwd", "ready.payload"),
            cols: reqNumber(payload, "cols", "ready.payload"),
            rows: reqNumber(payload, "rows", "ready.payload"),
          },
        };
      case "output":
        return {
          type,
          payload: {
            data: reqString(payload, "data", "output.payload"),
          },
        };
      case "exited":
        return {
          type,
          payload: {
            exit_code: optNumber(payload, "exit_code", "exited.payload"),
            signal: optString(payload, "signal", "exited.payload"),
          },
        };
      case "error":
        return {
          type,
          payload: {
            code: reqString(payload, "code", "error.payload"),
            message: reqString(payload, "message", "error.payload"),
          },
        };
      default:
        return null;
    }
  } catch {
    return null;
  }
}

function reqStringArray(value: unknown, label: string): string[] {
  return reqArray(value, label, (item, itemLabel) => {
    if (typeof item !== "string") {
      throw new Error(`Expected string at ${itemLabel}`);
    }
    return item;
  });
}

function decodeGithubDiffSide(value: unknown, label: string): GithubDiffSide {
  if (value === "LEFT" || value === "RIGHT") {
    return value;
  }
  throw new Error(`Invalid GithubDiffSide at ${label}`);
}

function decodeGithubReviewDecision(
  value: unknown,
  label: string,
): GithubReviewDecision {
  if (value === "comment" || value === "approve" || value === "request_changes") {
    return value;
  }
  throw new Error(`Invalid GithubReviewDecision at ${label}`);
}

function decodeOutboundActionKind(
  value: unknown,
  label: string,
): OutboundActionKind {
  if (
    value === "mailing_list_reply" ||
    value === "mailing_list_series" ||
    value === "github_pr_review"
  ) {
    return value;
  }
  throw new Error(`Invalid OutboundActionKind at ${label}`);
}

function decodePreSendIssueSeverity(
  value: unknown,
  label: string,
): PreSendIssueSeverity {
  if (value === "error" || value === "warning") {
    return value;
  }
  throw new Error(`Invalid PreSendIssueSeverity at ${label}`);
}

function decodePreSendIssue(value: unknown, label: string): PreSendIssueDto {
  const obj = asRecord(value, label);
  return {
    code: reqString(obj, "code", label),
    field: reqString(obj, "field", label),
    severity: decodePreSendIssueSeverity(obj.severity, `${label}.severity`),
    message: reqString(obj, "message", label),
  };
}

function decodeMailTrailer(value: unknown, label: string): MailTrailer {
  const obj = asRecord(value, label);
  return {
    key: reqString(obj, "key", label),
    value: reqString(obj, "value", label),
  };
}

function decodeDraftInlineComment(
  value: unknown,
  label: string,
): DraftInlineCommentDto {
  const obj = asRecord(value, label);
  return {
    id: optString(obj, "id", label),
    file_path: reqString(obj, "file_path", label),
    diff_side: decodeGithubDiffSide(obj.diff_side, `${label}.diff_side`),
    start_line: reqNumber(obj, "start_line", label),
    end_line: optNumber(obj, "end_line", label),
    body: reqString(obj, "body", label),
    origin: optString(obj, "origin", label),
    source_label: optString(obj, "source_label", label),
    source_suggestion_id: optString(obj, "source_suggestion_id", label),
    thread_id: optString(obj, "thread_id", label),
    patch_index: optNumber(obj, "patch_index", label),
    message_id: optString(obj, "message_id", label),
    user_edited:
      obj.user_edited === undefined || obj.user_edited === null
        ? undefined
        : reqBoolean(obj, "user_edited", label),
    code_context: optString(obj, "code_context", label),
  };
}

export function decodeReplyDraftDto(
  value: unknown,
  label = "ReplyDraftDto",
): ReplyDraftDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    target_revision: optString(obj, "target_revision", label),
    target_message_id: optString(obj, "target_message_id", label),
    reply_to_addr: optString(obj, "reply_to_addr", label),
    subject: optString(obj, "subject", label),
    to: reqStringArray(obj.to, `${label}.to`),
    cc: reqStringArray(obj.cc, `${label}.cc`),
    review_decision:
      obj.review_decision === undefined || obj.review_decision === null
        ? undefined
        : decodeGithubReviewDecision(
            obj.review_decision,
            `${label}.review_decision`,
          ),
    body_text: reqString(obj, "body_text", label),
    quote_block: optString(obj, "quote_block", label),
    manual_body: optString(obj, "manual_body", label),
    closing_note: optString(obj, "closing_note", label),
    inline_comments: reqArray(
      obj.inline_comments,
      `${label}.inline_comments`,
      decodeDraftInlineComment,
    ),
    dismissed_inline_ids:
      obj.dismissed_inline_ids === undefined || obj.dismissed_inline_ids === null
        ? []
        : reqStringArray(obj.dismissed_inline_ids, `${label}.dismissed_inline_ids`),
    trim_context: reqBoolean(obj, "trim_context", label),
    trailers: reqArray(obj.trailers, `${label}.trailers`, decodeMailTrailer),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeGetReplyDraftResponse(
  value: unknown,
): GetReplyDraftResponse {
  const obj = asRecord(value, "GetReplyDraftResponse");
  return {
    submitted_review_id: optString(obj,"submitted_review_id","GetReplyDraftResponse"),
    draft:
      obj.draft === undefined || obj.draft === null
        ? undefined
        : decodeReplyDraftDto(obj.draft, "GetReplyDraftResponse.draft"),
  };
}

export function decodeSaveReplyDraftResponse(
  value: unknown,
): SaveReplyDraftResponse {
  const obj = asRecord(value, "SaveReplyDraftResponse");
  return {
    draft: decodeReplyDraftDto(obj.draft, "SaveReplyDraftResponse.draft"),
    audit_id: reqNumber(obj, "audit_id", "SaveReplyDraftResponse"),
  };
}

export function decodeDeleteReplyDraftResponse(
  value: unknown,
): DeleteReplyDraftResponse {
  const obj = asRecord(value, "DeleteReplyDraftResponse");
  return {
    deleted: reqBoolean(obj, "deleted", "DeleteReplyDraftResponse"),
    audit_id: optNumber(obj, "audit_id", "DeleteReplyDraftResponse"),
  };
}

function decodeStringArray(value: unknown, label: string): string[] {
  if (!Array.isArray(value)) {
    throw new Error(`Expected array at ${label}`);
  }
  return value.map((item, idx) => {
    if (typeof item !== "string") {
      throw new Error(`Expected string at ${label}[${idx}]`);
    }
    return item;
  });
}

function decodeSeriesToolStatus(
  value: unknown,
  label: string,
): SeriesToolStatusDto {
  const obj = asRecord(value, label);
  return {
    available: reqBoolean(obj, "available", label),
    source: optString(obj, "source", label),
    reason: optString(obj, "reason", label),
  };
}

function decodeSeriesToolAvailability(
  value: unknown,
  label: string,
): SeriesToolAvailabilityDto {
  const obj = asRecord(value, label);
  return {
    b4: decodeSeriesToolStatus(obj.b4, `${label}.b4`),
    get_maintainer: decodeSeriesToolStatus(
      obj.get_maintainer,
      `${label}.get_maintainer`,
    ),
    checkpatch: decodeSeriesToolStatus(obj.checkpatch, `${label}.checkpatch`),
  };
}

function decodeSeriesCommit(value: unknown, label: string): SeriesCommitDto {
  const obj = asRecord(value, label);
  const rawTrailers = obj.trailers;
  if (!Array.isArray(rawTrailers)) {
    throw new Error(`Expected array at ${label}.trailers`);
  }
  return {
    oid: reqString(obj, "oid", label),
    index: reqNumber(obj, "index", label),
    total: reqNumber(obj, "total", label),
    subject: reqString(obj, "subject", label),
    author: reqString(obj, "author", label),
    trailers: rawTrailers.map((t, idx) =>
      decodeMailTrailer(t, `${label}.trailers[${idx}]`),
    ),
  };
}

function decodeSeriesChangelogEntry(
  value: unknown,
  label: string,
): SeriesChangelogEntryDto {
  const obj = asRecord(value, label);
  return {
    version: reqString(obj, "version", label),
    notes: reqString(obj, "notes", label),
  };
}

function decodeCoverLetterDraft(
  value: unknown,
  label: string,
): CoverLetterDraftDto {
  const obj = asRecord(value, label);
  const rawChangelog = obj.changelog;
  if (!Array.isArray(rawChangelog)) {
    throw new Error(`Expected array at ${label}.changelog`);
  }
  const rawTrailers = obj.trailers;
  if (!Array.isArray(rawTrailers)) {
    throw new Error(`Expected array at ${label}.trailers`);
  }
  return {
    subject: reqString(obj, "subject", label),
    version: reqNumber(obj, "version", label),
    body_72col: reqString(obj, "body_72col", label),
    changelog: rawChangelog.map((c, idx) =>
      decodeSeriesChangelogEntry(c, `${label}.changelog[${idx}]`),
    ),
    to: decodeStringArray(obj.to, `${label}.to`),
    cc: decodeStringArray(obj.cc, `${label}.cc`),
    trailers: rawTrailers.map((t, idx) =>
      decodeMailTrailer(t, `${label}.trailers[${idx}]`),
    ),
    base_ref: optString(obj, "base_ref", label),
    updated_at: optNumber(obj, "updated_at", label),
  };
}

export function decodeSeriesPrepResponse(value: unknown): SeriesPrepResponse {
  const obj = asRecord(value, "SeriesPrepResponse");
  const rawCommits = obj.commits;
  if (!Array.isArray(rawCommits)) {
    throw new Error("Expected array at SeriesPrepResponse.commits");
  }
  return {
    item_id: reqString(obj, "item_id", "SeriesPrepResponse"),
    worktree_available: reqBoolean(
      obj,
      "worktree_available",
      "SeriesPrepResponse",
    ),
    worktree_path: optString(obj, "worktree_path", "SeriesPrepResponse"),
    worktree_reason: optString(obj, "worktree_reason", "SeriesPrepResponse"),
    base_commit: optString(obj, "base_commit", "SeriesPrepResponse"),
    commits: rawCommits.map((c, idx) =>
      decodeSeriesCommit(c, `SeriesPrepResponse.commits[${idx}]`),
    ),
    cover_letter: decodeCoverLetterDraft(
      obj.cover_letter,
      "SeriesPrepResponse.cover_letter",
    ),
    tools: decodeSeriesToolAvailability(obj.tools, "SeriesPrepResponse.tools"),
  };
}

export function decodeSaveCoverLetterResponse(
  value: unknown,
): SaveCoverLetterResponse {
  const obj = asRecord(value, "SaveCoverLetterResponse");
  const rawWarnings = obj.line_warnings;
  if (!Array.isArray(rawWarnings)) {
    throw new Error("Expected array at SaveCoverLetterResponse.line_warnings");
  }
  return {
    draft_id: reqString(obj, "draft_id", "SaveCoverLetterResponse"),
    audit_id: reqNumber(obj, "audit_id", "SaveCoverLetterResponse"),
    cover_letter: decodeCoverLetterDraft(
      obj.cover_letter,
      "SaveCoverLetterResponse.cover_letter",
    ),
    line_warnings: rawWarnings.map((w, idx) =>
      decodePreSendIssue(w, `SaveCoverLetterResponse.line_warnings[${idx}]`),
    ),
  };
}

export function decodeSeriesReorderResponse(
  value: unknown,
): SeriesReorderResponse {
  const obj = asRecord(value, "SeriesReorderResponse");
  const rawCommits = obj.commits;
  if (!Array.isArray(rawCommits)) {
    throw new Error("Expected array at SeriesReorderResponse.commits");
  }
  return {
    commits: rawCommits.map((c, idx) =>
      decodeSeriesCommit(c, `SeriesReorderResponse.commits[${idx}]`),
    ),
    method: reqString(obj, "method", "SeriesReorderResponse"),
    b4_prep_detected: reqBoolean(
      obj,
      "b4_prep_detected",
      "SeriesReorderResponse",
    ),
    audit_id: reqNumber(obj, "audit_id", "SeriesReorderResponse"),
  };
}

function decodeSeriesRecipient(
  value: unknown,
  label: string,
): SeriesRecipientDto {
  const obj = asRecord(value, label);
  return {
    name: optString(obj, "name", label),
    email: reqString(obj, "email", label),
    formatted: reqString(obj, "formatted", label),
    roles: decodeStringArray(obj.roles, `${label}.roles`),
  };
}

export function decodeSeriesMaintainersResponse(
  value: unknown,
): SeriesMaintainersResponse {
  const obj = asRecord(value, "SeriesMaintainersResponse");
  const rawTo = obj.to;
  const rawCc = obj.cc;
  if (!Array.isArray(rawTo) || !Array.isArray(rawCc)) {
    throw new Error("Expected arrays at SeriesMaintainersResponse.to/cc");
  }
  return {
    available: reqBoolean(obj, "available", "SeriesMaintainersResponse"),
    reason: optString(obj, "reason", "SeriesMaintainersResponse"),
    to: rawTo.map((r, idx) =>
      decodeSeriesRecipient(r, `SeriesMaintainersResponse.to[${idx}]`),
    ),
    cc: rawCc.map((r, idx) =>
      decodeSeriesRecipient(r, `SeriesMaintainersResponse.cc[${idx}]`),
    ),
    raw_count: reqNumber(obj, "raw_count", "SeriesMaintainersResponse"),
  };
}

function decodeCheckpatchSeverity(
  value: unknown,
  label: string,
): CheckpatchSeverity {
  if (value === "error" || value === "warning" || value === "check") {
    return value;
  }
  throw new Error(`Expected CheckpatchSeverity at ${label}`);
}

function decodeCheckpatchDiagnostic(
  value: unknown,
  label: string,
): CheckpatchDiagnosticDto {
  const obj = asRecord(value, label);
  return {
    patch_index: reqNumber(obj, "patch_index", label),
    file: optString(obj, "file", label),
    line: optNumber(obj, "line", label),
    severity: decodeCheckpatchSeverity(obj.severity, `${label}.severity`),
    rule: optString(obj, "rule", label),
    message: reqString(obj, "message", label),
  };
}

export function decodeSeriesCheckpatchResponse(
  value: unknown,
): SeriesCheckpatchResponse {
  const obj = asRecord(value, "SeriesCheckpatchResponse");
  const rawDiags = obj.diagnostics;
  if (!Array.isArray(rawDiags)) {
    throw new Error("Expected array at SeriesCheckpatchResponse.diagnostics");
  }
  return {
    available: reqBoolean(obj, "available", "SeriesCheckpatchResponse"),
    reason: optString(obj, "reason", "SeriesCheckpatchResponse"),
    patches_checked: reqNumber(
      obj,
      "patches_checked",
      "SeriesCheckpatchResponse",
    ),
    error_count: reqNumber(obj, "error_count", "SeriesCheckpatchResponse"),
    warning_count: reqNumber(obj, "warning_count", "SeriesCheckpatchResponse"),
    check_count: reqNumber(obj, "check_count", "SeriesCheckpatchResponse"),
    diagnostics: rawDiags.map((d, idx) =>
      decodeCheckpatchDiagnostic(
        d,
        `SeriesCheckpatchResponse.diagnostics[${idx}]`,
      ),
    ),
  };
}

function decodeOutboundPayload(
  value: unknown,
  label = "OutboundPayloadDto",
): OutboundPayloadDto {
  const obj = asRecord(value, label);
  const kind = reqString(obj, "kind", label);
  if (kind === "mailing_list_reply") {
    return {
      kind,
      item_id: reqString(obj, "item_id", label),
      subject: reqString(obj, "subject", label),
      in_reply_to: optString(obj, "in_reply_to", label),
      references: reqStringArray(obj.references, `${label}.references`),
      to: reqStringArray(obj.to, `${label}.to`),
      cc: reqStringArray(obj.cc, `${label}.cc`),
      body_72col: reqString(obj, "body_72col", label),
      trailers: reqArray(obj.trailers, `${label}.trailers`, decodeMailTrailer),
      target_revision: optString(obj, "target_revision", label),
    };
  }
  if (kind === "mailing_list_series") {
    return {
      kind,
      item_id: reqString(obj, "item_id", label),
      cover_letter: optString(obj, "cover_letter", label),
      patches: reqArray(obj.patches, `${label}.patches`, (p, pl) => {
        const po = asRecord(p, pl);
        return {
          index: reqNumber(po, "index", pl),
          subject: reqString(po, "subject", pl),
          body: reqString(po, "body", pl),
        };
      }),
      to: reqStringArray(obj.to, `${label}.to`),
      cc: reqStringArray(obj.cc, `${label}.cc`),
      trailers: reqArray(obj.trailers, `${label}.trailers`, decodeMailTrailer),
      target_revision: optString(obj, "target_revision", label),
      total_patches: optNumber(obj, "total_patches", label),
      in_reply_to: optString(obj, "in_reply_to", label),
      references:
        obj.references === undefined || obj.references === null
          ? undefined
          : reqStringArray(obj.references, `${label}.references`),
    };
  }
  if (kind === "github_pr_review") {
    return {
      kind,
      item_id: reqString(obj, "item_id", label),
      repo_slug: reqString(obj, "repo_slug", label),
      pr_number: reqNumber(obj, "pr_number", label),
      head_sha: reqString(obj, "head_sha", label),
      decision: decodeGithubReviewDecision(obj.decision, `${label}.decision`),
      summary: reqString(obj, "summary", label),
      inline_comments: reqArray(
        obj.inline_comments,
        `${label}.inline_comments`,
        (c, cl) => {
          const co = asRecord(c, cl);
          return {
            file_path: reqString(co, "file_path", cl),
            diff_side: decodeGithubDiffSide(co.diff_side, `${cl}.diff_side`),
            start_line: reqNumber(co, "start_line", cl),
            end_line: optNumber(co, "end_line", cl),
            body: reqString(co, "body", cl),
          };
        },
      ),
    };
  }
  throw new Error(`Invalid OutboundPayloadDto.kind: ${kind}`);
}

export function decodeDraftDryRunResponse(value: unknown): DraftDryRunResponse {
  const obj = asRecord(value, "DraftDryRunResponse");
  return {
    ok: reqBoolean(obj, "ok", "DraftDryRunResponse"),
    protocol: decodeProtocolKind(obj.protocol, "DraftDryRunResponse.protocol"),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      "DraftDryRunResponse.action_kind",
    ),
    payload_sha256: reqString(obj, "payload_sha256", "DraftDryRunResponse"),
    dry_run_audit_id: reqNumber(obj, "dry_run_audit_id", "DraftDryRunResponse"),
    preview_text: reqString(obj, "preview_text", "DraftDryRunResponse"),
    payload: decodeOutboundPayload(obj.payload, "DraftDryRunResponse.payload"),
    errors: reqArray(obj.errors, "DraftDryRunResponse.errors", decodePreSendIssue),
    warnings: reqArray(
      obj.warnings,
      "DraftDryRunResponse.warnings",
      decodePreSendIssue,
    ),
    read_only_notice: reqString(obj, "read_only_notice", "DraftDryRunResponse"),
  };
}

export function decodeSeriesPreflightResponse(
  value: unknown,
): SeriesPreflightResponse {
  const obj = asRecord(value, "SeriesPreflightResponse");
  const rawErrors = obj.errors;
  const rawWarnings = obj.warnings;
  if (!Array.isArray(rawErrors) || !Array.isArray(rawWarnings)) {
    throw new Error("Expected arrays at SeriesPreflightResponse.errors/warnings");
  }
  return {
    ok: reqBoolean(obj, "ok", "SeriesPreflightResponse"),
    payload_sha256: reqString(obj, "payload_sha256", "SeriesPreflightResponse"),
    dry_run_audit_id: reqNumber(
      obj,
      "dry_run_audit_id",
      "SeriesPreflightResponse",
    ),
    errors: rawErrors.map((e, idx) =>
      decodePreSendIssue(e, `SeriesPreflightResponse.errors[${idx}]`),
    ),
    warnings: rawWarnings.map((w, idx) =>
      decodePreSendIssue(w, `SeriesPreflightResponse.warnings[${idx}]`),
    ),
    payload: decodeOutboundPayload(
      obj.payload,
      "SeriesPreflightResponse.payload",
    ),
    maintainers:
      obj.maintainers === undefined || obj.maintainers === null
        ? undefined
        : decodeSeriesMaintainersResponse(obj.maintainers),
    checkpatch:
      obj.checkpatch === undefined || obj.checkpatch === null
        ? undefined
        : decodeSeriesCheckpatchResponse(obj.checkpatch),
  };
}

function decodeTrailerProvenance(
  value: unknown,
  label: string,
): CollectedTrailerDto["provenance"] {
  if (
    value === "community_collected_via_b4" ||
    value === "local_daemon_verified" ||
    value === "human_manual"
  ) {
    return value;
  }
  throw new Error(`Invalid TrailerProvenance at ${label}`);
}

function decodeCollectedTrailer(
  value: unknown,
  label: string,
): CollectedTrailerDto {
  const obj = asRecord(value, label);
  return {
    key: reqString(obj, "key", label),
    value: reqString(obj, "value", label),
    provenance: decodeTrailerProvenance(obj.provenance, `${label}.provenance`),
    commit_sha: optString(obj, "commit_sha", label),
    source_detail: optString(obj, "source_detail", label),
  };
}

function decodeAuthorVerificationOutcome(
  value: unknown,
  label: string,
): AuthorVerificationOutcomeDto {
  const obj = asRecord(value, label);
  return {
    passed: reqBoolean(obj, "passed", label),
    exit_code: optNumber(obj, "exit_code", label),
    command_label: reqString(obj, "command_label", label),
    digest_sha256: reqString(obj, "digest_sha256", label),
    summary: reqString(obj, "summary", label),
    provenance: decodeTrailerProvenance(obj.provenance, `${label}.provenance`),
  };
}

function decodeAuthorVersionBump(
  value: unknown,
  label: string,
): AuthorVersionBumpDto {
  const obj = asRecord(value, label);
  return {
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    previous_revision: reqString(obj, "previous_revision", label),
    next_revision: reqString(obj, "next_revision", label),
    previous_commit_index: optNumber(obj, "previous_commit_index", label),
    next_commit_index: optNumber(obj, "next_commit_index", label),
    new_head_sha: optString(obj, "new_head_sha", label),
  };
}

export function decodeAuthorIterationResult(
  value: unknown,
): AuthorIterationResultDto {
  const label = "AuthorIterationResultDto";
  const obj = asRecord(value, label);
  const verification =
    obj.verification === undefined || obj.verification === null
      ? undefined
      : decodeAuthorVerificationOutcome(
          obj.verification,
          `${label}.verification`,
        );
  return {
    item_id: reqString(obj, "item_id", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    version_bump: decodeAuthorVersionBump(
      obj.version_bump,
      `${label}.version_bump`,
    ),
    changelog_text: reqString(obj, "changelog_text", label),
    draft_id: reqString(obj, "draft_id", label),
    human_edit_audit_id: reqNumber(obj, "human_edit_audit_id", label),
    ai_suggestion_audit_id: reqNumber(obj, "ai_suggestion_audit_id", label),
    worktree_path: reqString(obj, "worktree_path", label),
    modified_files: reqArray(obj.modified_files, `${label}.modified_files`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    verification,
    agent_summary: reqString(obj, "agent_summary", label),
    addressed_feedback_count: reqNumber(obj, "addressed_feedback_count", label),
    rejected_actions: reqArray(obj.rejected_actions, `${label}.rejected_actions`, (item, itemLabel) => {
      if (typeof item !== "string") {
        throw new Error(`Expected string at ${itemLabel}`);
      }
      return item;
    }),
    trailers: reqArray(obj.trailers, `${label}.trailers`, decodeCollectedTrailer),
    never_pushed_or_sent: reqBoolean(obj, "never_pushed_or_sent", label),
  };
}

export function decodeB4TrailersUpdateResponse(
  value: unknown,
): B4TrailersUpdateResponse {
  const label = "B4TrailersUpdateResponse";
  const obj = asRecord(value, label);
  return {
    item_id: reqString(obj, "item_id", label),
    worktree_path: reqString(obj, "worktree_path", label),
    trailers: reqArray(obj.trailers, `${label}.trailers`, decodeCollectedTrailer),
    community_count: reqNumber(obj, "community_count", label),
    local_verified_count: reqNumber(obj, "local_verified_count", label),
    human_manual_count: reqNumber(obj, "human_manual_count", label),
    raw_output_summary: reqString(obj, "raw_output_summary", label),
    audit_id: reqNumber(obj, "audit_id", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

function decodeGithubRepoSearchItem(
  value: unknown,
  label: string,
): GithubRepoSearchItemDto {
  const obj = asRecord(value, label);
  return {
    full_name: reqString(obj, "full_name", label),
    name: reqString(obj, "name", label),
    description: optString(obj, "description", label),
    url: reqString(obj, "url", label),
    stargazers_count: reqNumber(obj, "stargazers_count", label),
    is_private: reqBoolean(obj, "is_private", label),
  };
}

export function decodeGithubRepoSearchResponse(
  value: unknown,
): GithubRepoSearchResponse {
  const label = "GithubRepoSearchResponse";
  const obj = asRecord(value, label);
  return {
    query: reqString(obj, "query", label),
    items: reqArray(obj.items, `${label}.items`, decodeGithubRepoSearchItem),
  };
}

function decodeGithubAuthAccount(
  value: unknown,
  label: string,
): GithubAuthAccountDto {
  const obj = asRecord(value, label);
  return {
    host: reqString(obj, "host", label),
    username: reqString(obj, "username", label),
    active: reqBoolean(obj, "active", label),
    protocol: optString(obj, "protocol", label),
    scopes: reqArray(obj.scopes ?? [], `${label}.scopes`, (entry, l) => {
      if (typeof entry !== "string") {
        throw new Error(`${l}: expected string`);
      }
      return entry;
    }),
  };
}

export function decodeGithubAuthStatusResponse(
  value: unknown,
): GithubAuthStatusResponse {
  const label = "GithubAuthStatusResponse";
  const obj = asRecord(value, label);
  return {
    gh_available: reqBoolean(obj, "gh_available", label),
    accounts: reqArray(obj.accounts, `${label}.accounts`, decodeGithubAuthAccount),
    active_account: optString(obj, "active_account", label),
    error: optString(obj, "error", label),
  };
}

function decodeLocalGitRemote(
  value: unknown,
  label: string,
): LocalGitRemoteDto {
  const obj = asRecord(value, label);
  return {
    name: reqString(obj, "name", label),
    fetch_url: reqString(obj, "fetch_url", label),
    github_slug: optString(obj, "github_slug", label),
  };
}

function decodeDiscoveredMailingList(
  value: unknown,
  label: string,
): DiscoveredMailingListDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    name: reqString(obj, "name", label),
    list_address: reqString(obj, "list_address", label),
    description: reqString(obj, "description", label),
    kind: decodeSubscriptionKind(obj.kind, `${label}.kind`),
    query_expr: reqString(obj, "query_expr", label),
    source: reqString(obj, "source", label),
    subscribed: reqBoolean(obj, "subscribed", label),
    subscription_id: optString(obj, "subscription_id", label),
  };
}

export function decodeDiscoveredMailingListsResponse(
  value: unknown,
): DiscoveredMailingListsResponse {
  const label = "DiscoveredMailingListsResponse";
  const obj = asRecord(value, label);
  return {
    repo_id: optString(obj, "repo_id", label),
    slug: optString(obj, "slug", label),
    local_git_path: optString(obj, "local_git_path", label),
    items: reqArray(obj.items, `${label}.items`, decodeDiscoveredMailingList),
  };
}

export function decodeInspectLocalRepoResponse(
  value: unknown,
): InspectLocalRepoResponse {
  const label = "InspectLocalRepoResponse";
  const obj = asRecord(value, label);
  return {
    local_path: reqString(obj, "local_path", label),
    remotes: reqArray(obj.remotes, `${label}.remotes`, decodeLocalGitRemote),
    detected_slug: optString(obj, "detected_slug", label),
    upstream_slug: optString(obj, "upstream_slug", label),
    is_fork: reqBoolean(obj, "is_fork", label),
    suggested_display_name: optString(obj, "suggested_display_name", label),
    suggested_protocol: decodeProtocolKind(
      obj.suggested_protocol,
      `${label}.suggested_protocol`,
    ),
    gh_lookup_note: optString(obj, "gh_lookup_note", label),
    discovered_mailing_lists: reqArray(
      obj.discovered_mailing_lists,
      `${label}.discovered_mailing_lists`,
      decodeDiscoveredMailingList,
    ),
  };
}

function decodeLogLevel(value: unknown, label: string): LogLevel {
  if (
    value === "trace" ||
    value === "debug" ||
    value === "info" ||
    value === "warn" ||
    value === "error"
  ) {
    return value;
  }
  throw new Error(`Invalid LogLevel at ${label}`);
}

function decodeLogFormat(value: unknown, label: string): LogFormat {
  if (value === "text" || value === "json") {
    return value;
  }
  throw new Error(`Invalid LogFormat at ${label}`);
}

function optStringRecord(
  obj: JsonRecord,
  key: string,
  label: string,
): { [key in string]: string } | undefined {
  const v = obj[key];
  if (v === undefined || v === null) {
    return undefined;
  }
  const rec = asRecord(v, `${label}.${key}`);
  const out: { [key in string]: string } = {};
  for (const [k, entry] of Object.entries(rec)) {
    if (typeof entry !== "string") {
      throw new Error(`Expected string at ${label}.${key}.${k}`);
    }
    out[k] = entry;
  }
  return out;
}

function decodeLogEntry(value: unknown, label: string): LogEntryDto {
  const obj = asRecord(value, label);
  const fields = optStringRecord(obj, "fields", label);
  return {
    timestamp_unix_ms: reqNumber(obj, "timestamp_unix_ms", label),
    level: decodeLogLevel(obj.level, `${label}.level`),
    source: reqString(obj, "source", label),
    component: reqString(obj, "component", label),
    message: reqString(obj, "message", label),
    ...(fields !== undefined ? { fields } : {}),
  };
}

export function decodeLogListResponse(value: unknown): LogListResponse {
  const label = "LogListResponse";
  const obj = asRecord(value, label);
  return {
    entries: reqArray(obj.entries, `${label}.entries`, decodeLogEntry),
    log_dir: reqString(obj, "log_dir", label),
    log_level: decodeLogLevel(obj.log_level, `${label}.log_level`),
    log_format: decodeLogFormat(obj.log_format, `${label}.log_format`),
    total_retained: reqNumber(obj, "total_retained", label),
  };
}

export function decodeFrontendLogEventResponse(
  value: unknown,
): FrontendLogEventResponse {
  const label = "FrontendLogEventResponse";
  const obj = asRecord(value, label);
  return {
    accepted: reqBoolean(obj, "accepted", label),
  };
}

export function decodeDiagnosticLogBundle(
  value: unknown,
): DiagnosticLogBundleDto {
  const label = "DiagnosticLogBundleDto";
  const obj = asRecord(value, label);
  return {
    exported_at: reqNumber(obj, "exported_at", label),
    daemon_version: reqString(obj, "daemon_version", label),
    api_version: reqString(obj, "api_version", label),
    log_level: decodeLogLevel(obj.log_level, `${label}.log_level`),
    log_format: decodeLogFormat(obj.log_format, `${label}.log_format`),
    redacted: reqBoolean(obj, "redacted", label),
    entries: reqArray(obj.entries, `${label}.entries`, decodeLogEntry),
  };
}

function decodeOutboundMailDeliveryStatus(
  value: unknown,
  label: string,
): OutboundMailDeliveryStatus {
  if (
    value === "in_progress" ||
    value === "sent" ||
    value === "partial_failure" ||
    value === "indeterminate" ||
    value === "failed"
  ) {
    return value;
  }
  throw new Error(`Invalid OutboundMailDeliveryStatus at ${label}`);
}

function decodeOutboundMailMessageStatus(
  value: unknown,
  label: string,
): OutboundMailMessageStatus {
  if (
    value === "pending" ||
    value === "sent" ||
    value === "indeterminate" ||
    value === "failed" ||
    value === "skipped_after_failure"
  ) {
    return value;
  }
  throw new Error(`Invalid OutboundMailMessageStatus at ${label}`);
}

function decodeOutboundMailTransport(
  value: unknown,
  label: string,
): OutboundMailTransport {
  if (value === "git_send_email" || value === "b4_send") {
    return value;
  }
  throw new Error(`Invalid OutboundMailTransport at ${label}`);
}

function decodeOutboundMailMessageRecord(
  value: unknown,
  label: string,
): OutboundMailMessageRecordDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    delivery_id: reqString(obj, "delivery_id", label),
    sequence_index: reqNumber(obj, "sequence_index", label),
    label: reqString(obj, "label", label),
    message_id: optString(obj, "message_id", label),
    subject: reqString(obj, "subject", label),
    recipients: reqStringArray(obj.recipients, `${label}.recipients`),
    status: decodeOutboundMailMessageStatus(obj.status, `${label}.status`),
    transport_output: optString(obj, "transport_output", label),
    error_message: optString(obj, "error_message", label),
    sent_at: optNumber(obj, "sent_at", label),
  };
}

export function decodeOutboundMailDelivery(
  value: unknown,
  label = "OutboundMailDeliveryDto",
): OutboundMailDeliveryDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      `${label}.action_kind`,
    ),
    transport: decodeOutboundMailTransport(obj.transport, `${label}.transport`),
    payload_sha256: reqString(obj, "payload_sha256", label),
    approval_token_id: reqString(obj, "approval_token_id", label),
    status: decodeOutboundMailDeliveryStatus(obj.status, `${label}.status`),
    total_messages: reqNumber(obj, "total_messages", label),
    sent_count: reqNumber(obj, "sent_count", label),
    failed_count: reqNumber(obj, "failed_count", label),
    error_summary: optString(obj, "error_summary", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
    messages: reqArray(
      obj.messages,
      `${label}.messages`,
      decodeOutboundMailMessageRecord,
    ),
  };
}

export function decodeOutboundMailDeliveryList(
  value: unknown,
): OutboundMailDeliveryDto[] {
  return reqArray(
    value,
    "OutboundMailDeliveryDto[]",
    decodeOutboundMailDelivery,
  );
}

export function decodePreSendCheckResponse(
  value: unknown,
): PreSendCheckResponse {
  const label = "PreSendCheckResponse";
  const obj = asRecord(value, label);
  return {
    ok: reqBoolean(obj, "ok", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      `${label}.action_kind`,
    ),
    payload_sha256: reqString(obj, "payload_sha256", label),
    dry_run_audit_id: reqNumber(obj, "dry_run_audit_id", label),
    errors: reqArray(obj.errors, `${label}.errors`, decodePreSendIssue),
    warnings: reqArray(obj.warnings, `${label}.warnings`, decodePreSendIssue),
  };
}

export function decodeIssueApprovalTokenResponse(
  value: unknown,
): IssueApprovalTokenResponse {
  const label = "IssueApprovalTokenResponse";
  const obj = asRecord(value, label);
  return {
    token_id: reqString(obj, "token_id", label),
    approval_token: reqString(obj, "approval_token", label),
    protocol: decodeProtocolKind(obj.protocol, `${label}.protocol`),
    action_kind: decodeOutboundActionKind(
      obj.action_kind,
      `${label}.action_kind`,
    ),
    payload_sha256: reqString(obj, "payload_sha256", label),
    created_at: reqNumber(obj, "created_at", label),
    expires_at: reqNumber(obj, "expires_at", label),
    dry_run_audit_id: optNumber(obj, "dry_run_audit_id", label),
  };
}

export function decodeSendOutboundMailResponse(
  value: unknown,
): SendOutboundMailResponse {
  const label = "SendOutboundMailResponse";
  const obj = asRecord(value, label);
  return {
    delivery: decodeOutboundMailDelivery(obj.delivery, `${label}.delivery`),
    approval_audit_id: reqNumber(obj, "approval_audit_id", label),
    outcome_audit_id: reqNumber(obj, "outcome_audit_id", label),
  };
}

export function decodeResumeOutboundMailPreflightResponse(
  value: unknown,
): ResumeOutboundMailPreflightResponse {
  const label = "ResumeOutboundMailPreflightResponse";
  const obj = asRecord(value, label);
  return {
    delivery_id: reqString(obj, "delivery_id", label),
    transport: decodeOutboundMailTransport(obj.transport, `${label}.transport`),
    original_payload: decodeOutboundPayload(
      obj.original_payload,
      `${label}.original_payload`,
    ),
    unsent_payload: decodeOutboundPayload(
      obj.unsent_payload,
      `${label}.unsent_payload`,
    ),
    ok: reqBoolean(obj, "ok", label),
    payload_sha256: reqString(obj, "payload_sha256", label),
    dry_run_audit_id: reqNumber(obj, "dry_run_audit_id", label),
    errors: reqArray(obj.errors, `${label}.errors`, decodePreSendIssue),
    warnings: reqArray(obj.warnings, `${label}.warnings`, decodePreSendIssue),
  };
}

function decodeGithubReviewSubmissionStatus(
  value: unknown,
  label: string,
): GithubReviewSubmissionStatus {
  if (
    value === "in_progress" ||
    value === "submitted" ||
    value === "indeterminate" ||
    value === "failed"
  ) {
    return value;
  }
  throw new Error(`Invalid GithubReviewSubmissionStatus at ${label}`);
}

function decodeGithubHeadFreshness(
  value: unknown,
  label: string,
): GithubHeadFreshnessDto {
  const obj = asRecord(value, label);
  return {
    payload_head_sha: reqString(obj, "payload_head_sha", label),
    db_head_sha: optString(obj, "db_head_sha", label),
    live_head_sha: optString(obj, "live_head_sha", label),
    is_fresh: reqBoolean(obj, "is_fresh", label),
    warning: optString(obj, "warning", label),
  };
}

export function decodeGithubReviewSubmission(
  value: unknown,
  label = "GithubReviewSubmissionDto",
): GithubReviewSubmissionDto {
  const obj = asRecord(value, label);
  return {
    id: reqString(obj, "id", label),
    item_id: reqString(obj, "item_id", label),
    repo_slug: reqString(obj, "repo_slug", label),
    pr_number: reqNumber(obj, "pr_number", label),
    head_sha: reqString(obj, "head_sha", label),
    decision: decodeGithubReviewDecision(obj.decision, `${label}.decision`),
    payload_sha256: reqString(obj, "payload_sha256", label),
    approval_token_id: reqString(obj, "approval_token_id", label),
    status: decodeGithubReviewSubmissionStatus(obj.status, `${label}.status`),
    github_review_id: optString(obj, "github_review_id", label),
    github_html_url: optString(obj, "github_html_url", label),
    inline_comment_count: reqNumber(obj, "inline_comment_count", label),
    error_message: optString(obj, "error_message", label),
    created_at: reqNumber(obj, "created_at", label),
    updated_at: reqNumber(obj, "updated_at", label),
  };
}

export function decodeGithubReviewSubmissionList(
  value: unknown,
): GithubReviewSubmissionDto[] {
  return reqArray(
    value,
    "GithubReviewSubmissionDto[]",
    decodeGithubReviewSubmission,
  );
}

export function decodeSubmitGithubPrReviewResponse(
  value: unknown,
): SubmitGithubPrReviewResponse {
  const label = "SubmitGithubPrReviewResponse";
  const obj = asRecord(value, label);
  return {
    submission: decodeGithubReviewSubmission(
      obj.submission,
      `${label}.submission`,
    ),
    head_freshness: decodeGithubHeadFreshness(
      obj.head_freshness,
      `${label}.head_freshness`,
    ),
    approval_audit_id: reqNumber(obj, "approval_audit_id", label),
    result_audit_id: reqNumber(obj, "result_audit_id", label),
  };
}

export function decodeStorageDetails(value: unknown): StorageDetailsDto {
  const label = "StorageDetails";
  const data = asRecord(value, label);
  if (!Array.isArray(data.trees) || !Array.isArray(data.caches)) throw new Error("Invalid storage details");
  return {
    artifact_limit_mb:reqNumber(data,"artifact_limit_mb",label), compilations:decodeCompilations(data.compilations),
    limit_mb: reqNumber(data, "limit_mb", label),
    managed: reqBoolean(data, "managed", label),
    busy: reqBoolean(data, "busy", label),
    trees: data.trees.map((tree: unknown) => {
      const t = asRecord(tree, label);
      return {
        id: reqString(t, "id", label), title: reqString(t, "title", label),
        artifact_bytes:reqNumber(t,"artifact_bytes",label), artifact_snapshot:reqString(t,"artifact_snapshot",label),
        approved:reqBoolean(t,"approved",label), active:reqBoolean(t,"active",label),
        revision: reqString(t, "revision", label), pinned: reqBoolean(t, "pinned", label),
        protection: reqString(t, "protection", label), bytes: reqNumber(t, "bytes", label),
        last_used_at: reqNumber(t, "last_used_at", label),
      };
    }),
    caches: data.caches.map((entry: unknown) => {
      const e = asRecord(entry, label);
      return {
        key: reqString(e, "key", label), bytes: reqNumber(e, "bytes", label),
        modified_at: reqNumber(e, "modified_at", label),
      };
    }),
  };
}

export function decodeCompilations(value:unknown):CompilationStatsDto[] {
  if (!Array.isArray(value)) throw new Error("Invalid compilation statistics");
  return value.map((entry:unknown) => {
    const label="CompilationStats", o=asRecord(entry,label);
    return {label:reqString(o,"label",label),hits:reqNumber(o,"hits",label),misses:reqNumber(o,"misses",label),
      reads:reqNumber(o,"reads",label),measured_at:reqNumber(o,"measured_at",label)};
  });
}

function decodeSample(value: unknown, label: string): TokenSample {
  const sample = asRecord(value, label);
  const counts = asRecord(sample.counts, label);
  return {
    model: optString(sample, "model", label) ?? null,
    at: reqNumber(sample, "at", label),
    counts: {
      totalTokens: reqNumber(counts, "totalTokens", label),
      inputTokens: optNumber(counts, "inputTokens", label) ?? null,
      outputTokens: optNumber(counts, "outputTokens", label) ?? null,
      cachedReadTokens: optNumber(counts, "cachedReadTokens", label) ?? null,
      cachedWriteTokens: optNumber(counts, "cachedWriteTokens", label) ?? null,
      thoughtTokens: optNumber(counts, "thoughtTokens", label) ?? null,
    },
  };
}

export function decodeUsageReport(value: unknown): UsageReport {
  const obj = asRecord(value, "usage");
  return {
    partial: reqBoolean(obj, "partial", "usage"),
    checked_at: optNumber(obj, "checked_at", "usage") ?? null,
    account: optString(obj, "account", "usage") ?? null,
    windows: reqArray(obj.windows, "windows", (value, label) => {
      const w = asRecord(value, label);
      return {
        label: reqString(w, "label", label),
        remaining: reqNumber(w, "remaining", label),
        resets_at: optNumber(w, "resets_at", label) ?? null,
      };
    }),
    records: reqArray(obj.records, "records", (value, label) => {
      const r = asRecord(value, label);
      return {
        session: reqString(r, "session", label),
        provider: reqString(r, "provider", label),
        reported_usd: optNumber(r, "reported_usd", label) ?? null,
        sample: decodeSample(r.sample, label),
      };
    }),
  };
}

export function decodeWorkspaceSession(value: unknown, label = "WorkspaceSession"): WorkspaceSession {
  const obj = asRecord(value, label);
  return { full_access: reqBoolean(obj, "full_access", label), item_id: reqString(obj, "item_id", label), revision: reqString(obj, "revision", label) };
}

export function decodeWorkbench(value: unknown): WorkbenchResponse {
  const label = "WorkbenchResponse";
  const obj = asRecord(value, label);
  return {
    checkout: reqString(obj, "checkout", label),
    checkouts: reqArray(obj.checkouts, "checkouts", (entry, name) => {
      const w = asRecord(entry, name);
      return { path: reqString(w, "path", name), branch: reqString(w, "branch", name) };
    }),
    upstream: optString(obj, "upstream", label) ?? null,
    ahead: optNumber(obj, "ahead", label) ?? null,
    behind: optNumber(obj, "behind", label) ?? null,
    local_branches: reqArray(obj.local_branches, "local_branches", decodeStringItem),
    branches: reqArray(obj.branches, "branches", decodeStringItem),
    commits: reqArray(obj.commits, "commits", decodeStringItem),
    head: reqString(obj, "head", label),
    base: reqString(obj, "base", label),
    target: reqString(obj, "target", label),
    fingerprint: reqString(obj, "fingerprint", label),
    files: reqArray(obj.files, "files", decodeDiffFile),
    item_id: optString(obj, "item_id", label) ?? null,
    revision: optString(obj, "revision", label) ?? null,
  };
}

export function decodeSource(value:unknown): SourceResponse {
  const label = "SourceResponse";
  const obj = asRecord(value, label);
  return {
    ...(obj.symbols != null ? {symbols: decodeSymbols(obj.symbols)} : {}),
    ...(obj.analysis != null ? {analysis: decodeAnalysis(obj.analysis)} : {}),
    directories: reqArray(obj.directories, "directories", decodeStringItem),
    files: reqArray(obj.files, "files", decodeStringItem),
    content: optString(obj, "content", label) ?? null,
    version: optString(obj, "version", label) ?? null,
  };
}

function decodeAnalysis(value: unknown) {
  const obj = asRecord(value, "SourceAnalysis");
  const legend = reqStringArray(obj.legend, "legend");
  const tokens = reqArray(obj.tokens, "tokens", (item, label) => {
    if (typeof item !== "number" || !Number.isSafeInteger(item) || item < 0 || item > 0xffffffff)
      throw new Error(label);
    return item;
  });
  if (tokens.length % 5 || tokens.some((n,i) => i % 5 === 3 && n >= legend.length))
    throw new Error("Invalid semantic tokens");
  return {
    database: reqString(obj, "database", "SourceAnalysis"),
    tokens, legend,
    diagnostics: reqArray(obj.diagnostics, "diagnostics", (item, label) => {
      const d = asRecord(item, label);
      return {
        line: reqNumber(d,"line",label), column: reqNumber(d,"column",label),
        end_line: reqNumber(d,"end_line",label), end_column: reqNumber(d,"end_column",label),
        severity: reqNumber(d,"severity",label), message: reqString(d,"message",label),
      };
    }),
  };
}

function decodeSymbols(value: unknown) {
  const obj = asRecord(value, "SourceSymbols");
  return {
    ...(obj.hover != null ? { hover: reqString(obj, "hover", "SourceSymbols") } : {}),
    incomplete: reqBoolean(obj, "incomplete", "SourceSymbols"),
    locations: reqArray(obj.locations, "locations", (item, label) => {
      const d = asRecord(item, label);
      return {
        path: reqString(d, "path", label),
        line: reqNumber(d, "line", label),
        column: reqNumber(d, "column", label),
        end_line: reqNumber(d, "end_line", label),
        end_column: reqNumber(d, "end_column", label),
      };
    }),
    completions: reqArray(obj.completions, "completions", (item, label) => {
      const d = asRecord(item, label);
      return {
        label: reqString(d, "label", label),
        insert: reqString(d, "insert", label),
        snippet: reqBoolean(d, "snippet", label),
        detail: reqString(d, "detail", label),
        rank: reqString(d, "rank", label),
        kind: reqNumber(d, "kind", label),
        start: optNumber(d, "start", label) ?? null,
        end: optNumber(d, "end", label) ?? null,
      };
    }),
  };
}

export function decodeIndexStatus(value: unknown): IndexStatus {
  const label = "IndexStatus";
  const o = asRecord(value, label);
  function progress(value: unknown) {
    const p = asRecord(value, label);
    const num = (k: string) => reqNumber(p, k, label);
    return {
      phase: reqString(p, "phase", label), file_status: reqString(p, "file_status", label),
      completed: num("completed"), total: num("total"), queued: num("queued"),
      indexed: num("indexed"), failed: num("failed"), logs: reqStringArray(p.logs, "logs"),
    };
  }
  return {
    running: reqBoolean(o, "running", label), checked: reqNumber(o,"checked",label),
    current: optString(o,"current",label) ?? null, mounted: optString(o,"mounted",label) ?? null,
    service: progress(o.service), publisher: progress(o.publisher),
    snapshots: reqArray(o.snapshots, "snapshots", item => {
      const s = asRecord(item, label);
      const num = (k: string) => reqNumber(s, k, label);
      const str = (k: string) => reqString(s, k, label);
      return {
        key: str("key"), revision: str("revision"), config: str("config"), version: str("version"),
        commands: num("commands"), shards: num("shards"), failed: num("failed"),
        bytes: num("bytes"), published: num("published"),
      };
    }),
  };
}

export function decodeUpdateStatus(value: unknown): UpdateStatus {
  const label = "UpdateStatus";
  const obj = asRecord(value, label);
  const version = (key: string) => {
    const text = reqString(obj, key, label);
    if (!/^\d+\.\d+\.\d+$/.test(text)) throw new Error("Invalid release version");
    return text;
  };
  return {
    current: version("current"),
    latest: version("latest"),
    notes: reqString(obj, "notes", label),
    signed: reqBoolean(obj, "signed", label),
    stale: reqBoolean(obj, "stale", label),
    checked_at: reqNumber(obj, "checked_at", label),
  };
}

function decodeTranslationVendor(
  value: unknown,
  label: string,
): TranslationVendor {
  if (
    value === "openai" ||
    value === "gemini" ||
    value === "deepseek" ||
    value === "openrouter" ||
    value === "ollama" ||
    value === "custom_openai" ||
    value === "agent"
  ) {
    return value;
  }
  throw new Error(`${label} must be a valid TranslationVendor`);
}

function decodeTranslateMode(value: unknown, label: string): TranslateMode {
  if (
    value === "reading" ||
    value === "github_pr_comment" ||
    value === "github_pr_summary" ||
    value === "mailing_list72_col"
  ) {
    return value;
  }
  throw new Error(`${label} must be a valid TranslateMode`);
}

function decodeApiProviderConfig(
  value: unknown,
  label: string,
): ApiProviderConfigDto {
  const obj = asRecord(value, label);
  return {
    base_url: reqString(obj, "base_url", label),
    model: reqString(obj, "model", label),
    reasoning_effort: optString(obj, "reasoning_effort", label) ?? "",
    has_api_key: reqBoolean(obj, "has_api_key", label),
    api_key_hint: optString(obj, "api_key_hint", label),
  };
}

export function decodeTranslationSettings(
  value: unknown,
): TranslationSettingsDto {
  const label = "TranslationSettingsDto";
  const obj = asRecord(value, label);
  const providersObj = asRecord(obj.providers, `${label}.providers`);
  const providers: TranslationSettingsDto["providers"] = {};
  for (const [key, entry] of Object.entries(providersObj)) {
    const vendor = decodeTranslationVendor(key, `${label}.providers`);
    providers[vendor] = decodeApiProviderConfig(
      entry,
      `${label}.providers.${key}`,
    );
  }
  const agent = asRecord(obj.agent, `${label}.agent`);
  const provider =
    agent.provider === undefined || agent.provider === null
      ? undefined
      : decodeProviderKind(agent.provider, `${label}.agent.provider`);
  const model =
    agent.model === undefined || agent.model === null
      ? undefined
      : decodeSelection(agent.model, `${label}.agent.model`);
  return {
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    reading_target_language: reqString(obj, "reading_target_language", label),
    providers,
    agent: {
      provider,
      model,
    },
  };
}

export function decodeListTranslationModelsResponse(
  value: unknown,
): ListTranslationModelsResponse {
  const label = "ListTranslationModelsResponse";
  const obj = asRecord(value, label);
  return {
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    models: reqArray(obj.models, `${label}.models`, (item): TranslationModelDto => {
      const m = asRecord(item, `${label}.model`);
      return {
        id: reqString(m, "id", `${label}.model`),
        name: reqString(m, "name", `${label}.model`),
        efforts:
          m.efforts === undefined
            ? []
            : reqStringArray(m.efforts, `${label}.model.efforts`),
      };
    }),
  };
}

export function decodeTranslationModelInfoResponse(
  value: unknown,
): TranslationModelInfoResponse {
  const label = "TranslationModelInfoResponse";
  const obj = asRecord(value, label);
  return {
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    model: reqString(obj, "model", label),
    efforts:
      obj.efforts === undefined
        ? []
        : reqStringArray(obj.efforts, `${label}.efforts`),
  };
}

export function decodeTranslationProbeResponse(
  value: unknown,
): TranslationProbeResponse {
  const label = "TranslationProbeResponse";
  const obj = asRecord(value, label);
  return {
    ok: reqBoolean(obj, "ok", label),
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    provider_label: reqString(obj, "provider_label", label),
    model: optString(obj, "model", label),
    translated_sample: reqString(obj, "translated_sample", label),
    elapsed_ms: reqNumber(obj, "elapsed_ms", label),
  };
}

export function decodeTranslateTextResponse(
  value: unknown,
): TranslateTextResponse {
  const label = "TranslateTextResponse";
  const obj = asRecord(value, label);
  return {
    mode: decodeTranslateMode(obj.mode, `${label}.mode`),
    vendor: decodeTranslationVendor(obj.vendor, `${label}.vendor`),
    provider_label: reqString(obj, "provider_label", label),
    translated_text: reqString(obj, "translated_text", label),
    target_language: reqString(obj, "target_language", label),
    stripped_forbidden_trailers: reqBoolean(
      obj,
      "stripped_forbidden_trailers",
      label,
    ),
    warnings:
      obj.warnings === undefined
        ? []
        : reqStringArray(obj.warnings, `${label}.warnings`),
  };
}
