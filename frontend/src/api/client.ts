import type {
  ListTranslationModelsRequest,
  ListTranslationModelsResponse,
  ProviderPreferences,
  ProviderProbe,
  SaveTranslationSettingsRequest,
  TranslateTextRequest,
  TranslateTextResponse,
  TranslationModelInfoRequest,
  TranslationModelInfoResponse,
  TranslationProbeRequest,
  TranslationProbeResponse,
  TranslationSettingsDto,
} from "../generated";
import type { UpdateCheck } from "../generated";
import { readPreview } from "./readPreview";
import type { IndexAction } from "../generated";
import { tr } from "../i18n";
import type {StorageAction} from "../generated";
import type {PrRefreshRequest, PrRefreshStatus, PrLabelDto, PrPageRequest, PrPageResponse} from "../generated";
import {decodePrRefresh,decodePrPage,decodePrLabels,decodeStorage,decodeStorageDetails,decodeCompilations} from "./decoders";
import type {
  AgentProvidersResponse,
  AgentRunDto,
  AgentSuggestionsResponse,
  AuthorIterationRequest,
  AuthorIterationResultDto,
  B4TrailersUpdateRequest,
  B4TrailersUpdateResponse,
  BuildRecipeDto,
  BuildRunListResponse,
  CancelEnsembleRunResponse,
  ContextExpandDirection,
  CreateBuildRecipeRequest,
  CreateRepositoryRequest,
  CreateSessionRequest,
  CreateSubscriptionRequest,
  DaemonHealth,
  DaemonInfo,
  DeleteReplyDraftResponse,
  DiagnosticLogBundleDto,
  DiffContextResponse,
  DiffContextSide,
  DiscoveredMailingListsResponse,
  DraftDryRunRequest,
  DraftDryRunResponse,
  FrontendLogEventRequest,
  FrontendLogEventResponse,
  GetReplyDraftResponse,
  GithubAuthStatusResponse,
  GithubRepoSearchResponse,
  GithubReviewSubmissionDto,
  EnsembleClusterDecisionRequest,
  EnsembleClusterDecisionResponse,
  EnsembleRunListResponse,
  EnsembleRunRecordDto,
  InboxListResponse,
  InboxTriageFilter,
  InboxView,
  InspectLocalRepoRequest,
  InspectLocalRepoResponse,
  IssueApprovalTokenRequest,
  IssueApprovalTokenResponse,
  ItemDetailResponse,
  SourceRequest,
  SourceResponse,
  WorkbenchRequest,
  WorkspaceChat,
  WorkspaceTurn,
  ItemDiffResponse,
  ItemDiscussionResponse,
  LogListResponse,
  OutboundMailDeliveryDto,
  PinnedRepoTilesResponse,
  PreSendCheckRequest,
  PreSendCheckResponse,
  PrepareWorktreeRequest,
  RangeDiffResponse,
  RepositoryDto,
  ResumeOutboundMailPreflightRequest,
  ResumeOutboundMailPreflightResponse,
  ResumeOutboundMailRequest,
  SaveCoverLetterRequest,
  SaveCoverLetterResponse,
  SaveReplyDraftRequest,
  SaveReplyDraftResponse,
  SendOutboundMailRequest,
  SendOutboundMailResponse,
  SeriesCheckpatchRequest,
  SeriesCheckpatchResponse,
  SeriesMaintainersRequest,
  SeriesMaintainersResponse,
  SeriesPreflightRequest,
  SeriesPreflightResponse,
  SeriesPrepResponse,
  SeriesReorderRequest,
  SeriesReorderResponse,
  SessionInfo,
  SetFileViewedRequest,
  SetFileViewedResponse,
  StartAgentRunRequest,
  StartBuildRequest,
  StartEnsembleRunRequest,
  StateExportDto,
  SubmitGithubPrReviewRequest,
  SubmitGithubPrReviewResponse,
  SubscriptionDto,
  SwitchGithubAccountRequest,
  SyncRunResultDto,
  TranslateDraftRequest,
  TranslateDraftResponse,
  TriageActionRequest,
  TriageMutationResponse,
  UpdateAgentSuggestionRequest,
  UpdateAgentSuggestionResponse,
  UpdateBuildRecipeRequest,
  UpdateItemReadStateRequest,
  UpdateItemReadStateResponse,
  UpdateItemRoleRequest,
  UpdateRepositoryRequest,
  UpdateSubscriptionRequest,
  VerificationRunDto,
  WorktreeDto,
  WorktreeListResponse,
} from "../generated";
import {
  decodePreferences, decodeProbe,
  decodeListTranslationModelsResponse,
  decodeTranslateTextResponse,
  decodeTranslationModelInfoResponse,
  decodeTranslationProbeResponse,
  decodeTranslationSettings,
  decodeAgentProvidersResponse,
  decodeUsageReport,
  decodeWorkspaceSession,
  decodeAgentRun,
  decodeAgentSuggestionsResponse,
  decodeAuthorIterationResult,
  decodeB4TrailersUpdateResponse,
  decodeBuildRecipe,
  decodeBuildRecipeList,
  decodeBuildRunListResponse,
  decodeCancelEnsembleRunResponse,
  decodeDaemonHealth,
  decodeDaemonInfo,
  decodeUpdateStatus,
  decodeDeleteReplyDraftResponse,
  decodeDiagnosticLogBundle,
  decodeDiffContextResponse,
  decodeDiscoveredMailingListsResponse,
  decodeDraftDryRunResponse,
  decodeFrontendLogEventResponse,
  decodeGetReplyDraftResponse,
  decodeGithubAuthStatusResponse,
  decodeGithubRepoSearchResponse,
  decodeGithubReviewSubmissionList,
  decodeEnsembleClusterDecisionResponse,
  decodeEnsembleRunListResponse,
  decodeEnsembleRunRecord,
  decodeInboxListResponse,
  decodeInspectLocalRepoResponse,
  decodeIssueApprovalTokenResponse,
  decodeItemDetailResponse,
  decodeSource,
  decodeIndexStatus,
  decodeWorkbench,
  decodeItemDiffResponse,
  decodeItemDiscussionResponse,
  decodeLogListResponse,
  decodeOutboundMailDeliveryList,
  decodePinnedRepoTilesResponse,
  decodePreSendCheckResponse,
  decodeRangeDiffResponse,
  decodeRepository,
  decodeRepositoryList,
  decodeResumeOutboundMailPreflightResponse,
  decodeSaveCoverLetterResponse,
  decodeSaveReplyDraftResponse,
  decodeSendOutboundMailResponse,
  decodeSeriesCheckpatchResponse,
  decodeSeriesMaintainersResponse,
  decodeSeriesPreflightResponse,
  decodeSeriesPrepResponse,
  decodeSeriesReorderResponse,
  decodeSessionInfo,
  decodeSetFileViewedResponse,
  decodeStateExport,
  decodeSubmitGithubPrReviewResponse,
  decodeSubscription,
  decodeSubscriptionList,
  decodeSyncRunResult,
  decodeTranslateDraftResponse,
  decodeTriageMutationResponse,
  decodeUpdateAgentSuggestionResponse,
  decodeUpdateItemReadStateResponse,
  decodeVerificationRun,
  decodeWorktree,
  decodeWorktreeListResponse,
  isApiErrorBody,
} from "./decoders";
import { logger } from "../utils/logger";

const API_BASE = "/api/v1";
const CSRF_HEADER = "X-Coranto-Csrf";

export class CorantoApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "CorantoApiError";
    this.status = status;
    this.code = code;
  }
}

export interface InboxParams {
  filters?: string;
  author?: string;
  path?: string;
  prNumber?: string;
  openOnly?: boolean;
  view?: InboxView;
  repoId?: string | null;
  triage?: InboxTriageFilter;
  q?: string;
  limit?: number;
  offset?: number;
}

export interface DiffContextParams {
  revision?: string;
  filePath: string;
  side?: DiffContextSide;
  direction?: ContextExpandDirection;
  startLine?: number;
  endLine?: number;
  lines?: number;
  messageId?: string;
  patchIndex?: number;
}

export interface RangeDiffParams {
  fromRevision: string;
  toRevision: string;
  fromBase?: string;
  fromHead?: string;
  toBase?: string;
  toHead?: string;
}

export interface LogsParams {
  level?: string;
  component?: string;
  q?: string;
  limit?: number;
}

type HttpMethod = "GET" | "POST" | "PATCH" | "PUT" | "DELETE";
type Decoder<T> = (value: unknown) => T;

function isMutationMethod(method: HttpMethod): boolean {
  return method !== "GET";
}

function isCsrfError(status: number, code: string): boolean {
  return status === 403 && (code === "csrf_required" || code === "invalid_csrf");
}

function buildQuery(
  entries: ReadonlyArray<readonly [string, string | number | undefined | null]>,
): string {
  const params = new URLSearchParams();
  for (const [key, value] of entries) {
    if (value !== undefined && value !== null && value !== "") {
      params.set(key, String(value));
    }
  }
  const encoded = params.toString();
  return encoded.length > 0 ? `?${encoded}` : "";
}

/**
 * Strictly typed HTTP client for `corantod` with runtime response validation.
 *
 * Always sends requests to relative `/api/v1/...` paths with
 * `credentials: "same-origin"` so both Vite's dev proxy and `corantod`
 * production static hosting work identically over localhost and SSH port
 * forwarding. The CSRF token is held strictly in memory (never localStorage)
 * and hydrated via `GET /api/v1/auth/session`.
 */
export class CorantoApiClient {
  private csrfToken: string | null = null;
  private unauthorizedListeners = new Set<() => void>();

  setCsrfToken(token: string | null): void {
    this.csrfToken = token;
  }

  getCsrfToken(): string | null {
    return this.csrfToken;
  }

  onUnauthorized(listener: () => void): () => void {
    this.unauthorizedListeners.add(listener);
    return () => {
      this.unauthorizedListeners.delete(listener);
    };
  }

  private notifyUnauthorized(): void {
    this.csrfToken = null;
    for (const listener of this.unauthorizedListeners) {
      listener();
    }
  }

  private async readError(response: Response): Promise<{ code: string; message: string }> {
    let code = `http_${response.status}`;
    let message = response.statusText || "Request failed";
    try {
      const errBody: unknown = await response.json();
      if (isApiErrorBody(errBody)) {
        code = errBody.code;
        message = errBody.message;
      }
    } catch {
      // Response body may be empty or non-JSON; keep fallback status message.
    }
    return { code, message };
  }

  private async recoverCsrfToken(): Promise<boolean> {
    this.csrfToken = null;
    try {
      await this.getSession({ skipUnauthorizedEvent: true });
      return this.csrfToken !== null;
    } catch {
      return false;
    }
  }

  private async requestJson<T>(
    method: HttpMethod,
    path: string,
    decode: Decoder<T>,
    body?: unknown,
    options?: {
      signal?: AbortSignal;
      preview?: (value: T) => void;
      skipUnauthorizedEvent?: boolean;
      skipErrorLog?: boolean;
      csrfRetried?: boolean;
    },
  ): Promise<T> {
    const headers = new Headers({
      Accept: options?.preview ? "application/x-ndjson" : "application/json",
    });
    if (body !== undefined) {
      headers.set("Content-Type", "application/json");
    }
    if (isMutationMethod(method) && this.csrfToken !== null) {
      headers.set(CSRF_HEADER, this.csrfToken);
    }

    const shouldLogError = !options?.skipErrorLog && path !== "/logs/frontend";
    let response: Response;
    try {
      response = await fetch(`${API_BASE}${path}`, {
        method,
        signal:options?.signal,
        headers,
        credentials: "same-origin",
        body: body !== undefined ? JSON.stringify(body) : undefined,
      });
    } catch (err) {
      if (shouldLogError && !options?.signal?.aborted) {
        logger.error("api", err instanceof Error ? err.message : "Network request failed", {
          method,
          path,
        });
      }
      throw err;
    }

    if (response.ok) {
      if (options?.preview && response.body && response.headers.get("Content-Type")?.startsWith("application/x-ndjson")) {
        return readPreview(response.body, decode, options.preview);
      }
      let payload: unknown;
      try {
        payload = await response.json();
      } catch {
        if (shouldLogError) {
          logger.error("api", "Invalid JSON returned from daemon", {
            method,
            path,
            status: response.status,
          });
        }
        throw new CorantoApiError(
          response.status,
          "invalid_response",
          `Invalid JSON returned from ${path}`,
        );
      }
      try {
        return decode(payload);
      } catch (err) {
        if (shouldLogError) {
          logger.error("api", "Unexpected API response schema", {
            method,
            path,
            status: response.status,
          });
        }
        throw new CorantoApiError(
          response.status,
          "invalid_response",
          err instanceof Error
            ? `Unexpected response schema for ${path}: ${err.message}`
            : `Unexpected response schema for ${path}`,
        );
      }
    }

    const { code, message } = await this.readError(response);

    if (
      isMutationMethod(method) &&
      path !== "/auth/session" &&
      isCsrfError(response.status, code)
    ) {
      if (!options?.csrfRetried) {
        const recovered = await this.recoverCsrfToken();
        if (recovered) {
          return this.requestJson(method, path, decode, body, {
            ...options,
            csrfRetried: true,
          });
        }
      }
      this.csrfToken = null;
      if (!options?.skipUnauthorizedEvent) {
        this.notifyUnauthorized();
      }
    } else if (response.status === 401 && !options?.skipUnauthorizedEvent) {
      this.notifyUnauthorized();
    }

    if (shouldLogError && response.status !== 401) {
      const logFn = response.status >= 500 ? logger.error : logger.warn;
      logFn("api", message, {
        method,
        path,
        status: response.status,
        code,
      });
    }

    throw new CorantoApiError(response.status, code, message);
  }

  private async requestVoid(
    method: HttpMethod,
    path: string,
    options?: { csrfRetried?: boolean; body?: Blob },
  ): Promise<void> {
    const headers = new Headers({
      Accept: "application/json",
    });
    if (isMutationMethod(method) && this.csrfToken !== null) {
      headers.set(CSRF_HEADER, this.csrfToken);
    }
    let response: Response;
    try {
      response = await fetch(`${API_BASE}${path}`, {
        method,
        headers,
        body: options?.body,
        credentials: "same-origin",
      });
    } catch (err) {
      logger.error("api", err instanceof Error ? err.message : "Network request failed", {
        method,
        path,
      });
      throw err;
    }
    if (response.ok) {
      return;
    }

    const { code, message } = await this.readError(response);

    if (isMutationMethod(method) && isCsrfError(response.status, code)) {
      if (!options?.csrfRetried) {
        const recovered = await this.recoverCsrfToken();
        if (recovered) {
          return this.requestVoid(method, path, { ...options, csrfRetried: true });
        }
      }
      this.csrfToken = null;
      this.notifyUnauthorized();
    } else if (response.status === 401) {
      this.notifyUnauthorized();
    }

    if (response.status !== 401) {
      const logFn = response.status >= 500 ? logger.error : logger.warn;
      logFn("api", message, {
        method,
        path,
        status: response.status,
        code,
      });
    }

    throw new CorantoApiError(response.status, code, message);
  }

  async repoIcon(id: string, signal: AbortSignal) {
    const response = await fetch(`${API_BASE}/repos/${encodeURIComponent(id)}/icon`, {
      credentials: "same-origin", signal,
    });
    if (response.status === 204) return null;
    if (!response.ok || response.headers.get("content-type") !== "image/png") {
      throw new Error("Repository icon unavailable");
    }
    return { blob: await response.blob(), source: response.headers.get("x-coranto-icon") };
  }

  setRepoIcon(id: string, body?: File) {
    return this.requestVoid(body ? "POST" : "DELETE", `/repos/${encodeURIComponent(id)}/icon`, { body });
  }

  getHealth(): Promise<DaemonHealth> {
    return this.requestJson("GET", "/health", decodeDaemonHealth, undefined, {
      skipUnauthorizedEvent: true,
    });
  }

  async getSession(options?: { skipUnauthorizedEvent?: boolean }): Promise<SessionInfo> {
    const info = await this.requestJson(
      "GET",
      "/auth/session",
      decodeSessionInfo,
      undefined,
      { skipUnauthorizedEvent: options?.skipUnauthorizedEvent ?? true },
    );
    this.csrfToken = info.csrf_token;
    return info;
  }

  async createSession(bootstrapSecret?: string): Promise<SessionInfo> {
    const trimmed = bootstrapSecret?.trim();
    const req: CreateSessionRequest = {
      bootstrap_secret: trimmed && trimmed.length > 0 ? trimmed : null,
    };
    const info = await this.requestJson(
      "POST",
      "/auth/session",
      decodeSessionInfo,
      req,
      { skipUnauthorizedEvent: true },
    );
    this.csrfToken = info.csrf_token;
    return info;
  }

  checkUpdate(force: boolean) {
    return this.requestJson("POST", "/updates/check", decodeUpdateStatus, { force } satisfies UpdateCheck);
  }

  prepareUpdate() {
    return this.requestJson("POST", "/updates/prepare", (ticket) => {
      if (typeof ticket !== "string" || !ticket) throw new Error("Invalid installation ticket");
      return ticket;
    });
  }

  cancelUpdate(ticket: string) {
    return this.requestJson("POST", "/updates/cancel", (ok) => {
      if (ok !== true) throw new Error("Failed to resume daemon");
    }, ticket);
  }

  getInfo(): Promise<DaemonInfo> {
    return this.requestJson("GET", "/info", decodeDaemonInfo);
  }

  listInbox(params: InboxParams = {}): Promise<InboxListResponse> {
    const query = buildQuery([
      ["view", params.view],
      ["repo_id", params.repoId ?? undefined],
      ["triage", params.triage],
      ["q", params.q?.trim() || undefined],
      ["author", params.author],
      ["path", params.path],
      ["pr_number", params.prNumber],
      ["open_only", params.openOnly ? "true" : undefined],
      ["filters", params.filters],
      ["limit", params.limit],
      ["offset", params.offset],
    ]);
    return this.requestJson("GET", `/inbox${query}`, decodeInboxListResponse);
  }

  listPinnedRepos(): Promise<PinnedRepoTilesResponse> {
    return this.requestJson("GET", "/repos/pinned", decodePinnedRepoTilesResponse);
  }

  openItem(itemId: string,signal?:AbortSignal): Promise<ItemDetailResponse> {
    return this.requestJson("POST", `/items/${encodeURIComponent(itemId)}/open`, decodeItemDetailResponse,undefined,{signal});
  }

  getItemDetail(itemId: string): Promise<ItemDetailResponse> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}`,
      decodeItemDetailResponse,
    );
  }

  getItemDiscussion(itemId: string): Promise<ItemDiscussionResponse> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/discussion`,
      decodeItemDiscussionResponse,
    );
  }

  getItemDiff(itemId: string, revision?: string): Promise<ItemDiffResponse> {
    const query = buildQuery([["revision", revision]]);
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/diff${query}`,
      decodeItemDiffResponse,
    );
  }

  expandDiffContext(
    itemId: string,
    params: DiffContextParams,
  ): Promise<DiffContextResponse> {
    const query = buildQuery([
      ["revision", params.revision],
      ["file_path", params.filePath],
      ["side", params.side],
      ["direction", params.direction],
      ["start_line", params.startLine],
      ["end_line", params.endLine],
      ["lines", params.lines],
      ["message_id", params.messageId],
      ["patch_index", params.patchIndex],
    ]);
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/diff/context${query}`,
      decodeDiffContextResponse,
    );
  }

  getRangeDiff(
    itemId: string,
    params: RangeDiffParams,
  ): Promise<RangeDiffResponse> {
    const query = buildQuery([
      ["from_revision", params.fromRevision],
      ["to_revision", params.toRevision],
      ["from_base", params.fromBase?.trim() || undefined],
      ["from_head", params.fromHead?.trim() || undefined],
      ["to_base", params.toBase?.trim() || undefined],
      ["to_head", params.toHead?.trim() || undefined],
    ]);
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/range-diff${query}`,
      decodeRangeDiffResponse,
    );
  }

  setFileViewed(
    itemId: string,
    payload: SetFileViewedRequest,
  ): Promise<SetFileViewedResponse> {
    return this.requestJson(
      "PUT",
      `/items/${encodeURIComponent(itemId)}/viewed`,
      decodeSetFileViewedResponse,
      payload,
    );
  }

  getReplyDraft(itemId: string): Promise<GetReplyDraftResponse> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/draft`,
      decodeGetReplyDraftResponse,
    );
  }

  saveReplyDraft(
    itemId: string,
    payload: SaveReplyDraftRequest,
  ): Promise<SaveReplyDraftResponse> {
    return this.requestJson(
      "PUT",
      `/items/${encodeURIComponent(itemId)}/draft`,
      decodeSaveReplyDraftResponse,
      payload,
    );
  }

  deleteReplyDraft(itemId: string): Promise<DeleteReplyDraftResponse> {
    return this.requestJson(
      "DELETE",
      `/items/${encodeURIComponent(itemId)}/draft`,
      decodeDeleteReplyDraftResponse,
    );
  }

  dryRunReplyDraft(
    itemId: string,
    payload: DraftDryRunRequest = { options: { allow_human_signed_off_by: false, allow_human_tested_by: false } },
  ): Promise<DraftDryRunResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/draft/dry-run`,
      decodeDraftDryRunResponse,
      payload,
    );
  }

  mutateTriage(
    itemId: string,
    payload: TriageActionRequest,
  ): Promise<TriageMutationResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/triage`,
      decodeTriageMutationResponse,
      payload,
    );
  }

  updateItemRole(
    itemId: string,
    payload: UpdateItemRoleRequest,
  ): Promise<TriageMutationResponse> {
    return this.requestJson(
      "PATCH",
      `/items/${encodeURIComponent(itemId)}/role`,
      decodeTriageMutationResponse,
      payload,
    );
  }

  storageDetails(id: string, signal?: AbortSignal) {
    return this.requestJson("GET", "/storage/" + encodeURIComponent(id), decodeStorageDetails, undefined, {signal});
  }

  changeStorage(id: string, action: StorageAction) {
    return this.requestJson("POST", "/storage/" + encodeURIComponent(id), decodeCompilations, action);
  }

  storage(signal?: AbortSignal) {
    return this.requestJson("GET", "/storage", decodeStorage, undefined, {signal});
  }

  clangdIndex(repo: string, action: IndexAction, signal?: AbortSignal) {
    return this.requestJson("POST", "/repos/" + encodeURIComponent(repo) + "/workbench/index", decodeIndexStatus, action, {signal});
  }

  source(repo: string, payload: SourceRequest, signal?: AbortSignal, preview?: (value: SourceResponse) => void) {
    return this.requestJson("POST", `/repos/${encodeURIComponent(repo)}/workbench/source`, decodeSource, payload, {signal, preview});
  }

  openWorkspaceChat(repo: string, chat: WorkspaceChat) {
    return this.requestJson("POST", `/repos/${encodeURIComponent(repo)}/workbench/chat`, decodeWorkspaceSession, chat);
  }

  startWorkspaceRun(repo: string, turn: WorkspaceTurn) {
    return this.requestJson("POST", `/repos/${encodeURIComponent(repo)}/workbench/chat/run`, decodeAgentRun, turn);
  }

  workbench(repo: string, payload: WorkbenchRequest) {
    return this.requestJson("POST", `/repos/${encodeURIComponent(repo)}/workbench`, decodeWorkbench, payload);
  }

  listRepos(): Promise<RepositoryDto[]> {
    return this.requestJson("GET", "/repos", decodeRepositoryList);
  }

  createRepo(payload: CreateRepositoryRequest): Promise<RepositoryDto> {
    return this.requestJson("POST", "/repos", decodeRepository, payload);
  }

  updateRepo(
    repoId: string,
    payload: UpdateRepositoryRequest,
  ): Promise<RepositoryDto> {
    return this.requestJson(
      "PATCH",
      `/repos/${encodeURIComponent(repoId)}`,
      decodeRepository,
      payload,
    );
  }

  deleteRepo(repoId: string): Promise<void> {
    return this.requestVoid("DELETE", `/repos/${encodeURIComponent(repoId)}`);
  }

  stopSync(id:string) {
    return this.requestJson("POST", "/repos/"+encodeURIComponent(id)+"/sync/stop", value=>value===true);
  }

  refreshPrs(id: string, request: PrRefreshRequest, signal: AbortSignal): Promise<PrRefreshStatus> {
    return this.requestJson("POST", `/repos/${encodeURIComponent(id)}/pr-refresh`, decodePrRefresh, request, { signal });
  }

  cachedPrPage(id: string, request: PrPageRequest, signal: AbortSignal): Promise<PrPageResponse | null> {
    return this.requestJson("POST", `/repos/${encodeURIComponent(id)}/pr-page?local=true`,
      value => value === null ? null : decodePrPage(value), request, { signal });
  }

  cachedPrLabels(id: string, signal: AbortSignal): Promise<PrLabelDto[]> {
    return this.requestJson("GET", `/repos/${encodeURIComponent(id)}/labels?local=true`,
      decodePrLabels, undefined, { signal });
  }

  loadPrPage(id:string, request:PrPageRequest, signal:AbortSignal):Promise<PrPageResponse> {
    return this.requestJson("POST","/repos/"+encodeURIComponent(id)+"/pr-page",decodePrPage,request,{signal});
  }

  prLabels(id:string,term:string,signal:AbortSignal):Promise<PrLabelDto[]> {
    return this.requestJson("GET","/repos/"+encodeURIComponent(id)+"/labels?term="+encodeURIComponent(term),decodePrLabels,undefined,{signal});
  }

  setItemReadState(
    itemId: string,
    payload: UpdateItemReadStateRequest,
  ): Promise<UpdateItemReadStateResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/read`,
      decodeUpdateItemReadStateResponse,
      payload,
    );
  }

  syncRepo(repoId: string): Promise<SyncRunResultDto> {
    return this.requestJson(
      "POST",
      `/repos/${encodeURIComponent(repoId)}/sync`,
      decodeSyncRunResult,
    );
  }

  listSubscriptions(repoId?: string): Promise<SubscriptionDto[]> {
    const query = buildQuery([["repo_id", repoId]]);
    return this.requestJson(
      "GET",
      `/subscriptions${query}`,
      decodeSubscriptionList,
    );
  }

  createSubscription(
    payload: CreateSubscriptionRequest,
  ): Promise<SubscriptionDto> {
    return this.requestJson(
      "POST",
      "/subscriptions",
      decodeSubscription,
      payload,
    );
  }

  updateSubscription(
    subscriptionId: string,
    payload: UpdateSubscriptionRequest,
  ): Promise<SubscriptionDto> {
    return this.requestJson(
      "PATCH",
      `/subscriptions/${encodeURIComponent(subscriptionId)}`,
      decodeSubscription,
      payload,
    );
  }

  deleteSubscription(subscriptionId: string): Promise<void> {
    return this.requestVoid(
      "DELETE",
      `/subscriptions/${encodeURIComponent(subscriptionId)}`,
    );
  }

  syncSubscription(subscriptionId: string): Promise<SyncRunResultDto> {
    return this.requestJson(
      "POST",
      `/subscriptions/${encodeURIComponent(subscriptionId)}/sync`,
      decodeSyncRunResult,
    );
  }

  agentUsage(source: string, scope: "tokens" | "limits", mode?: "cached" | "auto" | "manual" | {completed: number}) {
    return this.requestJson("POST", "/agent/usage", decodeUsageReport, {source, scope, mode: mode === "manual" ? undefined : mode});
  }

  saveProviderPreferences(value: ProviderPreferences) {
    return this.requestJson("POST", "/agent/providers/preferences", decodePreferences, value);
  }

  probeProvider(request: ProviderProbe) {
    return this.requestJson("POST", "/agent/providers/probe", decodeProbe, request);
  }

  listAgentProviders(): Promise<AgentProvidersResponse> {
    return this.requestJson(
      "GET",
      "/agent/providers",
      decodeAgentProvidersResponse,
    );
  }

  startAgentRun(
    itemId: string,
    payload: StartAgentRunRequest,
  ): Promise<AgentRunDto> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/agent/runs`,
      decodeAgentRun,
      payload,
    );
  }

  stopAgentRun(runId: string): Promise<AgentRunDto> {
    return this.requestJson(
      "POST",
      `/agent/runs/${encodeURIComponent(runId)}/stop`,
      decodeAgentRun,
    );
  }

  listAgentSuggestions(
    itemId: string,
    revision?: string,
  ): Promise<AgentSuggestionsResponse> {
    const query = buildQuery([["revision", revision]]);
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/agent/suggestions${query}`,
      decodeAgentSuggestionsResponse,
    );
  }

  updateAgentSuggestionDecision(
    suggestionId: string,
    payload: UpdateAgentSuggestionRequest,
  ): Promise<UpdateAgentSuggestionResponse> {
    return this.requestJson(
      "POST",
      `/agent/suggestions/${encodeURIComponent(suggestionId)}/decision`,
      decodeUpdateAgentSuggestionResponse,
      payload,
    );
  }

  translateAgentDraft(
    itemId: string,
    payload: TranslateDraftRequest,
  ): Promise<TranslateDraftResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/agent/translate`,
      decodeTranslateDraftResponse,
      payload,
    );
  }

  getTranslationSettings(): Promise<TranslationSettingsDto> {
    return this.requestJson(
      "GET",
      "/translation/settings",
      decodeTranslationSettings,
    );
  }

  saveTranslationSettings(
    payload: SaveTranslationSettingsRequest,
  ): Promise<TranslationSettingsDto> {
    return this.requestJson(
      "PUT",
      "/translation/settings",
      decodeTranslationSettings,
      payload,
    );
  }

  listTranslationModels(
    payload: ListTranslationModelsRequest,
  ): Promise<ListTranslationModelsResponse> {
    return this.requestJson(
      "POST",
      "/translation/models",
      decodeListTranslationModelsResponse,
      payload,
    );
  }

  getTranslationModelInfo(
    payload: TranslationModelInfoRequest,
  ): Promise<TranslationModelInfoResponse> {
    return this.requestJson(
      "POST",
      "/translation/model-info",
      decodeTranslationModelInfoResponse,
      payload,
    );
  }

  probeTranslation(
    payload: TranslationProbeRequest,
  ): Promise<TranslationProbeResponse> {
    return this.requestJson(
      "POST",
      "/translation/probe",
      decodeTranslationProbeResponse,
      payload,
    );
  }

  translateText(payload: TranslateTextRequest): Promise<TranslateTextResponse> {
    return this.requestJson(
      "POST",
      "/translate",
      decodeTranslateTextResponse,
      payload,
    );
  }

  exportState(): Promise<StateExportDto> {
    return this.requestJson("GET", "/export", decodeStateExport);
  }

  listRecipes(repoId: string): Promise<BuildRecipeDto[]> {
    return this.requestJson(
      "GET",
      `/repos/${encodeURIComponent(repoId)}/recipes`,
      decodeBuildRecipeList,
    );
  }

  createRecipe(
    repoId: string,
    payload: CreateBuildRecipeRequest,
  ): Promise<BuildRecipeDto> {
    return this.requestJson(
      "POST",
      `/repos/${encodeURIComponent(repoId)}/recipes`,
      decodeBuildRecipe,
      payload,
    );
  }

  updateRecipe(
    recipeId: string,
    payload: UpdateBuildRecipeRequest,
  ): Promise<BuildRecipeDto> {
    return this.requestJson(
      "PATCH",
      `/recipes/${encodeURIComponent(recipeId)}`,
      decodeBuildRecipe,
      payload,
    );
  }

  deleteRecipe(recipeId: string): Promise<void> {
    return this.requestVoid("DELETE", `/recipes/${encodeURIComponent(recipeId)}`);
  }

  listItemBuilds(itemId: string): Promise<BuildRunListResponse> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/builds`,
      decodeBuildRunListResponse,
    );
  }

  startBuild(
    itemId: string,
    payload: StartBuildRequest,
  ): Promise<VerificationRunDto> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/builds`,
      decodeVerificationRun,
      payload,
    );
  }

  iterateAuthor(
    itemId: string,
    payload: AuthorIterationRequest,
  ): Promise<AuthorIterationResultDto> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/author/iterate`,
      decodeAuthorIterationResult,
      payload,
    );
  }

  syncB4Trailers(
    itemId: string,
    payload: B4TrailersUpdateRequest = { explicit_confirm: false },
  ): Promise<B4TrailersUpdateResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/author/trailers/update`,
      decodeB4TrailersUpdateResponse,
      payload,
    );
  }

  getBuildRun(runId: string): Promise<VerificationRunDto> {
    return this.requestJson(
      "GET",
      `/builds/${encodeURIComponent(runId)}`,
      decodeVerificationRun,
    );
  }

  cancelBuild(runId: string): Promise<VerificationRunDto> {
    return this.requestJson(
      "POST",
      `/builds/${encodeURIComponent(runId)}/cancel`,
      decodeVerificationRun,
    );
  }

  listWorktrees(): Promise<WorktreeListResponse> {
    return this.requestJson("GET", "/worktrees", decodeWorktreeListResponse);
  }

  prepareWorktree(
    itemId: string,
    payload: PrepareWorktreeRequest = {},
  ): Promise<WorktreeDto> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/worktree`,
      decodeWorktree,
      payload,
    );
  }

  deleteWorktree(worktreeId: string): Promise<void> {
    return this.requestVoid(
      "DELETE",
      `/worktrees/${encodeURIComponent(worktreeId)}`,
    );
  }

  getSeriesPrep(itemId: string): Promise<SeriesPrepResponse> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/series/prep`,
      decodeSeriesPrepResponse,
    );
  }

  saveCoverLetter(
    itemId: string,
    payload: SaveCoverLetterRequest,
  ): Promise<SaveCoverLetterResponse> {
    return this.requestJson(
      "PUT",
      `/items/${encodeURIComponent(itemId)}/series/cover-letter`,
      decodeSaveCoverLetterResponse,
      payload,
    );
  }

  reorderSeries(
    itemId: string,
    payload: SeriesReorderRequest,
  ): Promise<SeriesReorderResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/series/reorder`,
      decodeSeriesReorderResponse,
      payload,
    );
  }

  runSeriesMaintainers(
    itemId: string,
    payload: SeriesMaintainersRequest = {},
  ): Promise<SeriesMaintainersResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/series/maintainers`,
      decodeSeriesMaintainersResponse,
      payload,
    );
  }

  runSeriesCheckpatch(
    itemId: string,
    payload: SeriesCheckpatchRequest = {},
  ): Promise<SeriesCheckpatchResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/series/checkpatch`,
      decodeSeriesCheckpatchResponse,
      payload,
    );
  }

  runSeriesPreflight(
    itemId: string,
    payload: SeriesPreflightRequest = {},
  ): Promise<SeriesPreflightResponse> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/series/preflight`,
      decodeSeriesPreflightResponse,
      payload,
    );
  }

  runEnsemble(
    itemId: string,
    payload: StartEnsembleRunRequest,
  ): Promise<EnsembleRunRecordDto> {
    return this.requestJson(
      "POST",
      `/items/${encodeURIComponent(itemId)}/ensemble/run`,
      decodeEnsembleRunRecord,
      payload,
    );
  }

  listEnsembleRuns(
    itemId: string,
    revision?: string,
  ): Promise<EnsembleRunListResponse> {
    const query = buildQuery([["revision", revision]]);
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/ensemble/runs${query}`,
      decodeEnsembleRunListResponse,
    );
  }

  cancelEnsembleRun(runId: string): Promise<CancelEnsembleRunResponse> {
    return this.requestJson(
      "POST",
      `/ensemble/runs/${encodeURIComponent(runId)}/cancel`,
      decodeCancelEnsembleRunResponse,
    );
  }

  recordEnsembleClusterDecision(
    runId: string,
    clusterId: string,
    payload: EnsembleClusterDecisionRequest,
  ): Promise<EnsembleClusterDecisionResponse> {
    return this.requestJson(
      "POST",
      `/ensemble/runs/${encodeURIComponent(runId)}/clusters/${encodeURIComponent(clusterId)}/decision`,
      decodeEnsembleClusterDecisionResponse,
      payload,
    );
  }

  getGithubAuthStatus(): Promise<GithubAuthStatusResponse> {
    return this.requestJson(
      "GET",
      "/auth/github",
      decodeGithubAuthStatusResponse,
    );
  }

  switchGithubAccount(
    payload: SwitchGithubAccountRequest,
  ): Promise<GithubAuthStatusResponse> {
    return this.requestJson(
      "POST",
      "/auth/github/switch",
      decodeGithubAuthStatusResponse,
      payload,
    );
  }

  searchGithubRepos(query: string): Promise<GithubRepoSearchResponse> {
    const encoded = buildQuery([["q", query.trim()]]);
    return this.requestJson(
      "GET",
      `/onboarding/github-repos${encoded}`,
      decodeGithubRepoSearchResponse,
    );
  }

  inspectLocalRepo(
    payload: InspectLocalRepoRequest,
  ): Promise<InspectLocalRepoResponse> {
    return this.requestJson(
      "POST",
      "/onboarding/inspect-local-repo",
      decodeInspectLocalRepoResponse,
      payload,
    );
  }

  listOnboardingMailingLists(params: {
    slug?: string;
    localGitPath?: string;
  }): Promise<DiscoveredMailingListsResponse> {
    const query = buildQuery([
      ["slug", params.slug?.trim() || undefined],
      ["local_git_path", params.localGitPath?.trim() || undefined],
    ]);
    return this.requestJson(
      "GET",
      `/onboarding/mailing-lists${query}`,
      decodeDiscoveredMailingListsResponse,
    );
  }

  listRepoMailingLists(repoId: string): Promise<DiscoveredMailingListsResponse> {
    return this.requestJson(
      "GET",
      `/repos/${encodeURIComponent(repoId)}/mailing-lists`,
      decodeDiscoveredMailingListsResponse,
    );
  }

  listLogs(params: LogsParams = {}): Promise<LogListResponse> {
    const query = buildQuery([
      ["level", params.level && params.level !== "all" ? params.level : undefined],
      ["component", params.component?.trim() || undefined],
      ["q", params.q?.trim() || undefined],
      ["limit", params.limit],
    ]);
    return this.requestJson("GET", `/logs${query}`, decodeLogListResponse);
  }

  postFrontendLog(
    payload: FrontendLogEventRequest,
  ): Promise<FrontendLogEventResponse> {
    return this.requestJson(
      "POST",
      "/logs/frontend",
      decodeFrontendLogEventResponse,
      payload,
      { skipUnauthorizedEvent: true, skipErrorLog: true },
    );
  }

  exportDiagnosticLogs(): Promise<DiagnosticLogBundleDto> {
    return this.requestJson(
      "GET",
      "/logs/export",
      decodeDiagnosticLogBundle,
    );
  }

  outboundDryRun(payload: PreSendCheckRequest): Promise<PreSendCheckResponse> {
    return this.requestJson(
      "POST",
      "/outbound/dry-run",
      decodePreSendCheckResponse,
      payload,
    );
  }

  approveOutbound(
    payload: IssueApprovalTokenRequest,
  ): Promise<IssueApprovalTokenResponse> {
    return this.requestJson(
      "POST",
      "/outbound/approve",
      decodeIssueApprovalTokenResponse,
      payload,
    );
  }

  sendOutboundMail(
    payload: SendOutboundMailRequest,
  ): Promise<SendOutboundMailResponse> {
    return this.requestJson(
      "POST",
      "/outbound/mail/send",
      decodeSendOutboundMailResponse,
      payload,
    );
  }

  resumeOutboundMailPreflight(
    deliveryId: string,
    payload: ResumeOutboundMailPreflightRequest = {
      options: {
        allow_human_signed_off_by: false,
        allow_human_tested_by: false,
      },
    },
  ): Promise<ResumeOutboundMailPreflightResponse> {
    return this.requestJson(
      "POST",
      `/outbound/mail/deliveries/${encodeURIComponent(deliveryId)}/resume/preflight`,
      decodeResumeOutboundMailPreflightResponse,
      payload,
    );
  }

  resumeOutboundMail(
    deliveryId: string,
    payload: ResumeOutboundMailRequest,
  ): Promise<SendOutboundMailResponse> {
    return this.requestJson(
      "POST",
      `/outbound/mail/deliveries/${encodeURIComponent(deliveryId)}/resume`,
      decodeSendOutboundMailResponse,
      payload,
    );
  }

  listItemOutboundMailDeliveries(
    itemId: string,
  ): Promise<OutboundMailDeliveryDto[]> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/outbound/mail/deliveries`,
      decodeOutboundMailDeliveryList,
    );
  }

  submitGithubComment(payload: SubmitGithubPrReviewRequest): Promise<void> {
    return this.requestJson("POST", "/outbound/github/comment", (result) => {
      if (result !== true) throw new Error(tr("请刷新核对 GitHub 评论状态"));
    }, payload);
  }

  submitGithubThread(payload: SubmitGithubPrReviewRequest): Promise<void> {
    return this.requestJson("POST", "/outbound/github/thread", (result) => {
      if (result !== true) throw new Error(tr("请刷新核对 GitHub 讨论状态"));
    }, payload);
  }

  submitGithubPrReview(
    payload: SubmitGithubPrReviewRequest,
  ): Promise<SubmitGithubPrReviewResponse> {
    return this.requestJson(
      "POST",
      "/outbound/github/review",
      decodeSubmitGithubPrReviewResponse,
      payload,
    );
  }

  listItemGithubReviewSubmissions(
    itemId: string,
  ): Promise<GithubReviewSubmissionDto[]> {
    return this.requestJson(
      "GET",
      `/items/${encodeURIComponent(itemId)}/outbound/github/submissions`,
      decodeGithubReviewSubmissionList,
    );
  }
}

export const apiClient = new CorantoApiClient();
