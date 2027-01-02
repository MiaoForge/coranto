import type {
  AuthorChecklistEntryDto,
  AuthorFeedbackChecklistDto,
  InboxItemSummaryDto,
  InboxListResponse,
  ItemDetailResponse,
  NavigationTargetDto,
  PinnedRepoTileDto,
  PinnedRepoTilesResponse,
  RepositoryDto,
  SubscriptionDto,
  SyncRunResultDto,
  TriageMutationResponse,
  UpdateItemReadStateResponse,
} from "../../generated";
import {
  asRecord,
  optBoolean,
  optNumber,
  optString,
  optStringArray,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
} from "./primitives";
import {
  decodeAuthorFeedbackKind,
  decodeFileLineRef,
  decodeItemRole,
  decodeProtocolKind,
  decodeSubscriptionKind,
  decodeSyncStatus,
  decodeTriageState,
  optPrChecksState,
} from "./common";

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
