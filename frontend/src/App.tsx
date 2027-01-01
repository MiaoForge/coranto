import { tr, useLocale } from "./i18n";
import { usePrRefresh, useRefreshDelivery } from "./hooks/usePrRefresh";
import { useRepoSync, syncRepository } from "./store/repoSync";
import { codeFontCss, uiFontCss } from "./utils/typography";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import type {
  CreateBuildRecipeRequest,
  CreateRepositoryRequest,
  CreateSubscriptionRequest,
  ItemRole,
  SaveReplyDraftRequest,
  SubscriptionDto,
  TriageAction,
  UpdateBuildRecipeRequest,
  UpdateRepositoryRequest,
} from "./generated";
import { quotaProviders, refreshQuota, seedQuota } from "./api/quota";
import { apiClient, CorantoApiError } from "./api/client";
import {
  CorantoWsClient,
  invalidateQueriesForWsEvent,
  queryKeys,
} from "./api/ws";
import { AuthGate } from "./components/AuthGate";
import { BrandAppIcon } from "./components/BrandMark";
import { CommandPalette } from "./components/CommandPalette";
import { UpdateProvider } from "./components/SoftwareUpdate";
import { IconRail, type WorktreeBuildStatus } from "./components/IconRail";
import { CachedPrPreview } from "./components/CachedPrPreview";
import { Workbench } from "./components/Workbench";
import { MainCanvas } from "./components/MainCanvas";
import { QueueDrawer } from "./components/QueueDrawer";
import { SeriesPrepModal } from "./components/SeriesPrepModal";
import { SettingsPage } from "./components/SettingsPage";
import { ShortcutsModal } from "./components/ShortcutsModal";
import { TaskProgress } from "./components/TaskProgress";
import { Toast } from "./components/Toast";
import { UnreadUpdatesToast } from "./components/UnreadUpdatesToast";
import { useKeyboardShortcuts } from "./hooks/useKeyboardShortcuts";
import { markNextRouteReplace, useUrlRouting } from "./hooks/useUrlRouting";
import {
  type CodeAnchor,
  type ReplyTarget,
  orderQueueItems,
  useUiStore,
} from "./store/uiStore";
import { normalizeRepoPath, resolveDiffAnchor } from "./utils/discussion";
import { enqueueDraftOperation } from "./utils/draftQueue";
import {
  installGlobalErrorListeners,
  logger,
  setLogForwarder,
} from "./utils/logger";
import {
  composeMailingListBody,
  splitPersistedMlSections,
} from "./utils/replyComposer";
import {
  parseSearchQualifiers,
} from "./utils/inboxFilter";

function appendDraftNote(existing: string, note: string): string {
  const trimmedNote = note.trim();
  if (!trimmedNote || existing.includes(trimmedNote)) {
    return existing;
  }
  const trimmedExisting = existing.trimEnd();
  return trimmedExisting.length > 0
    ? `${trimmedExisting}\n\n${trimmedNote}`
    : trimmedNote;
}

const INBOX_PAGE_SIZE = 50;

export function App() {
  const locale = useLocale();
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const queryClient = useQueryClient();

  const selectedView = useUiStore((s) => s.selectedView);
  const triageFilter = useUiStore((s) => s.triageFilter);
  const selectedRepoId = useUiStore((s) => s.selectedRepoId);
  const selectedItemId = useUiStore((s) => s.selectedItemId);
  const searchQuery = useUiStore((s) => s.searchQuery);
  const queueSort = useUiStore((s) => s.queueSort);
  const queueFilters = useUiStore((s) => s.queueFilters);
  const authenticated = useUiStore((s) => s.authenticated);
  useEffect(() => {
    if (!authenticated) return;
    for (const provider of quotaProviders) {
      void seedQuota(queryClient, provider).catch(() => undefined);
    }
  }, [authenticated, queryClient]);
  const deliverRefresh = useRefreshDelivery(authenticated);
  const authPromptOpen = useUiStore((s) => s.authPromptOpen);
  const workbenchOpen = useUiStore((s) => s.workbenchOpen);
  const settingsOpen = useUiStore((s) => s.settingsOpen);
  const preferences = useUiStore((s) => s.preferences);
  const publishPlaceholderOpen = useUiStore((s) => s.publishPlaceholderOpen);

  const setSelectedItemId = useUiStore((s) => s.setSelectedItemId);
  const setPublishPlaceholderOpen = useUiStore((s) => s.setPublishPlaceholderOpen);
  const setAuthenticated = useUiStore((s) => s.setAuthenticated);

  useEffect(() => {
    const root = document.documentElement;
    root.style.setProperty("--font-sans", uiFontCss(preferences.uiFontFamily));
    root.style.setProperty("--font-mono", codeFontCss(preferences.codeFontFamily));
    root.style.setProperty("--ui-font-size", `${preferences.uiFontSize}px`);
    root.style.setProperty("--code-font-size", `${preferences.codeFontSize}px`);
    root.style.fontSize = `${preferences.uiFontSize}px`;
  }, [preferences]);
  const setAuthPromptOpen = useUiStore((s) => s.setAuthPromptOpen);
  const setWsConnected = useUiStore((s) => s.setWsConnected);
  const setActiveTab = useUiStore((s) => s.setActiveTab);
  const jumpToCodeAnchor = useUiStore((s) => s.jumpToCodeAnchor);
  const clearPendingCodeJump = useUiStore((s) => s.clearPendingCodeJump);
  const clearStaleItemState = useUiStore((s) => s.clearStaleItemState);
  const setCodeJumpNotice = useUiStore((s) => s.setCodeJumpNotice);
  const setReplyTarget = useUiStore((s) => s.setReplyTarget);
  const pushToast = useUiStore((s) => s.pushToast);
  const notifyInfo = useUiStore((s) => s.notifyInfo);
  const notifySuccess = useUiStore((s) => s.notifySuccess);
  const notifyError = useUiStore((s) => s.notifyError);
  const setAgentLiveProgress = useUiStore((s) => s.setAgentLiveProgress);
  const clearAgentLiveProgress = useUiStore((s) => s.clearAgentLiveProgress);

  const [sessionError, setSessionError] = useState<string | null>(null);
  const [attachingBuildItemId, setAttachingBuildItemId] = useState<
    string | null
  >(null);

  const wsRef = useRef<CorantoWsClient | null>(null);
  const reauthInFlightRef = useRef<Promise<void> | null>(null);
  const autoReauthExhaustedRef = useRef(false);
  const selectedItemIdRef = useRef<string | null>(selectedItemId);
  const inFlightViewedRef = useRef<Map<string, number>>(new Map());
  const deferredViewedItemsRef = useRef<Set<string>>(new Set());
  useEffect(() => {
    selectedItemIdRef.current = selectedItemId;
  }, [selectedItemId]);

  const hasInFlightViewedForItem = useCallback((itemId: string): boolean => {
    const prefix = `${itemId}:`;
    for (const [key, count] of inFlightViewedRef.current.entries()) {
      if (key.startsWith(prefix) && count > 0) {
        return true;
      }
    }
    return false;
  }, []);

  const beginAutoReauth = useCallback(() => {
    if (reauthInFlightRef.current) {
      return reauthInFlightRef.current;
    }
    if (autoReauthExhaustedRef.current) {
      setAuthenticated(false);
      return Promise.resolve();
    }
    autoReauthExhaustedRef.current = true;
    // Pause authenticated queries and close the stale socket without flashing AuthGate.
    useUiStore.setState({ authenticated: false, authPromptOpen: false });
    const attempt = apiClient
      .createSession()
      .then(async () => {
        setSessionError(null);
        setAuthenticated(true);
        await queryClient.invalidateQueries({
          predicate: (query) => query.queryKey[0] !== queryKeys.session[0],
        });
      })
      .catch((err: unknown) => {
        if (err instanceof CorantoApiError && err.status === 401) {
          setAuthenticated(false);
        } else {
          useUiStore.setState({ authenticated: false, authPromptOpen: false });
          setSessionError(
            err instanceof Error
              ? err.message
              : tr("无法连接本地 corantod 守护进程"),
          );
        }
      })
      .finally(() => {
        reauthInFlightRef.current = null;
      });
    reauthInFlightRef.current = attempt;
    return attempt;
  }, [queryClient, setAuthenticated]);

  useEffect(() => {
    const teardown = installGlobalErrorListeners();
    return teardown;
  }, []);

  useEffect(() => {
    if (!authenticated) {
      setLogForwarder(null);
      return;
    }
    setLogForwarder((payload) => apiClient.postFrontendLog(payload));
    return () => {
      setLogForwarder(null);
    };
  }, [authenticated]);

  useEffect(() => {
    const unsubscribe = apiClient.onUnauthorized(() => {
      logger.warn("auth", "session expired; attempting automatic re-auth");
      void beginAutoReauth();
    });
    return unsubscribe;
  }, [beginAutoReauth]);

  // Hydrate in-memory CSRF token from an active HttpOnly cookie on reload.
  // When no cookie session exists (401), automatically establish a same-origin
  // loopback session without prompting for a bootstrap secret; open AuthGate
  // only if the daemon explicitly requires a secret (POST returns 401).
  const sessionQuery = useQuery({
    queryKey: queryKeys.session,
    queryFn: async () => {
      try {
        return await apiClient.getSession({ skipUnauthorizedEvent: true });
      } catch (err) {
        if (err instanceof CorantoApiError && err.status === 401) {
          return await apiClient.createSession();
        }
        throw err;
      }
    },
    retry: false,
  });

  useEffect(() => {
    if (sessionQuery.isSuccess) {
      autoReauthExhaustedRef.current = false;
      setSessionError(null);
      setAuthenticated(true);
      logger.info("auth", "daemon session established");
    } else if (
      sessionQuery.error instanceof CorantoApiError &&
      sessionQuery.error.status === 401
    ) {
      setAuthenticated(false);
    }
  }, [
    sessionQuery.isSuccess,
    sessionQuery.dataUpdatedAt,
    sessionQuery.error,
    setAuthenticated,
  ]);

  const initialConnectionError =
    sessionError ??
    (sessionQuery.isError &&
    !(
      sessionQuery.error instanceof CorantoApiError &&
      sessionQuery.error.status === 401
    )
      ? sessionQuery.error instanceof Error
        ? sessionQuery.error.message
        : tr("无法连接本地 corantod 守护进程")
      : null);

  useEffect(() => {
    if (!authenticated) {
      wsRef.current?.dispose();
      wsRef.current = null;
      setWsConnected(false);
      return;
    }

    const client = new CorantoWsClient({
      onStatusChange: (connected) => {
        if (connected) {
          autoReauthExhaustedRef.current = false;
        }
        setWsConnected(connected);
      },
      onAuthExpired: () => {
        apiClient.setCsrfToken(null);
        void beginAutoReauth();
      },
      onEvent: (event, meta) => {
        if (event.type === "pr_refreshed") {
          deliverRefresh(event);
          return;
        }
        invalidateQueriesForWsEvent(queryClient, event, {
          isReconnectReady: meta.isReconnectReady,
          activeItemId: selectedItemIdRef.current,
          isViewedToggleInFlight: hasInFlightViewedForItem,
          onViewedInvalidationDeferred: (itemId) => {
            deferredViewedItemsRef.current.add(itemId);
          },
        });
        // A completion can be missed while disconnected. Keep local HTTP
        // requests pending but discard stale WebSocket-only indicators.
        if (meta.isReconnectReady) useRepoSync.setState({ progress: {} });
        if (event.type === "sync_progress") {
          const { stage, message, repo_id, subscription_id } = event.payload;
          if (!subscription_id) {
            if (stage === "starting" || stage === "pr_summary") {
              useRepoSync.setState(({ summary }) => ({
                summary: { ...summary, [repo_id]: stage === "starting" ? "" : message },
              }));
            }
            const label = stage === "mainline" ? tr("正在同步默认分支…")
              : stage === "discovering" ? tr("正在加载最近更新的开放 PR…")
              : stage === "pr_summary" ? tr("个人队列已更新，等待仓库同步完成…")
              : stage === "pr_personal" || stage === "pr_page" || stage === "pr_detail" ? message
              : stage === "pr_error" ? tr("部分 PR 读取失败，继续同步…")
              : tr("正在同步仓库…");
            useRepoSync.getState().report(repo_id, label, event.payload.completed, event.payload.total);
          }
        } else if (event.type === "sync_completed") {
          if (!event.payload.subscription_id) useRepoSync.getState().record(event.payload);
          if (event.payload.status === "cancelled") {
            pushToast({severity:"success",message:tr("已停止同步，保留已加载的条目"),dedupeKey:"sync"});
          } else if (event.payload.status === "failed") {
            pushToast({
              severity: "error",
              message: tr("同步失败：{0}", event.payload.error ?? tr("未知错误")),
              dedupeKey: "sync",
            });
          } else {
            pushToast({
              severity: "success",
              message: useRepoSync.getState().summary[event.payload.repo_id] || tr("同步完成：更新 {0} 条记录", event.payload.items_touched),
              dedupeKey: "sync",
            });
          }
        } else if (event.type === "build_step_log" && (event.payload.step_id === "clang-basic" || event.payload.step_id.startsWith("agent-check-"))) {
          const {item_id, chunk} = event.payload;
          const live = useUiStore.getState().agentLiveProgress[item_id];
          if (live?.stage === "review_test" && (event.payload.step_id === "clang-basic" || event.payload.step_id === `agent-check-${live.runId}`)) {
            const match = [...chunk.matchAll(/(?:^|[\r\n])\[(\d{1,7})\/(\d{1,7})\]/g)].at(-1);
            if (event.payload.step_id === "clang-basic" && chunk.includes("Running Clang BasicTests")) {
              setAgentLiveProgress(item_id, {...live, message: tr("正在运行 Clang BasicTests")});
            } else if (match && Number(match[2]) >= Number(match[1])) {
              const name = event.payload.step_id === "clang-basic" ? tr("正在构建 Clang BasicTests") : live.message.replace(/ · \d+\/\d+$/, "");
              setAgentLiveProgress(item_id, {...live, message: `${name} · ${match[1]}/${match[2]}`});
            }
          }
        } else if (event.type === "agent_run_progress") {
          setAgentLiveProgress(event.payload.item_id, {
            runId: event.payload.run_id,
            revision: event.payload.revision,
            stage: event.payload.stage,
            message: event.payload.message,
          });
        } else if (event.type === "agent_run_completed") {
          void refreshQuota(queryClient, event.payload.provider, event.payload.completed_at);
          void queryClient.invalidateQueries({queryKey:["agent-usage","coranto","tokens"]});
          clearAgentLiveProgress(event.payload.item_id, event.payload.run_id);
          const failed = event.payload.status === "failed";
          pushToast({
            severity: failed ? "error" : "info",
            message: failed ? tr("Agent 运行失败，请在任务记录中查看原因") :
              event.payload.status === "cancelled" ? tr("Agent 已停止") : tr("Agent 已完成，可查看任务记录"),
            dedupeKey: event.payload.run_id,
          });
        }
      },
    });
    wsRef.current = client;
    client.connect();

    return () => {
      client.dispose();
      if (wsRef.current === client) {
        wsRef.current = null;
      }
    };
  }, [
    authenticated,
    beginAutoReauth,
    clearAgentLiveProgress,
    deliverRefresh,
    hasInFlightViewedForItem,
    pushToast,
    queryClient,
    setAgentLiveProgress,
    setWsConnected,
  ]);

  const pinnedQuery = useQuery({
    queryKey: queryKeys.pinnedRepos,
    queryFn: () => apiClient.listPinnedRepos(),
    enabled: authenticated,
  });

  const reposQuery = useQuery({
    queryKey: queryKeys.repos,
    queryFn: () => apiClient.listRepos(),
    enabled: authenticated,
  });

  const subscriptionsQuery = useQuery({
    queryKey: queryKeys.subscriptions,
    queryFn: () => apiClient.listSubscriptions(),
    enabled: authenticated,
  });

  const parsedSearch = useMemo(
    () => parseSearchQualifiers(searchQuery),
    [searchQuery],
  );
  const [pageSize, setPageSize] = useState(INBOX_PAGE_SIZE);
  const criteria = {
    view: selectedView, repoId: selectedRepoId, triage: triageFilter,
    q: parsedSearch.textQuery,
    author: parsedSearch.authors[0]?.replace(/^@/, ""),
    path: parsedSearch.path,
    openOnly: parsedSearch.openOnly,
    prNumber: parsedSearch.prNumber,
    limit: pageSize,
    filters: JSON.stringify({
      labels: parsedSearch.labels,
      exact_labels: queueFilters.labels,
      authors: parsedSearch.authors.slice(1),
      repos: parsedSearch.repos,
      draft: parsedSearch.isDraft || (queueFilters.draft === "any" ? undefined : queueFilters.draft === "draft"),
      conflict: parsedSearch.isConflict || (queueFilters.conflict === "any" ? undefined : queueFilters.conflict === "conflict"),
      checks: queueFilters.checks === "any" ? parsedSearch.checks : [queueFilters.checks],
      review: queueFilters.review === "any" ? undefined : queueFilters.review,
      unread: queueFilters.unread === "unread",
      sort: queueSort,
    }),
  };
  const scopeKey = JSON.stringify(criteria);
  const [position, setPosition] = useState({ scopeKey, page: 1 });
  const page = position.scopeKey === scopeKey ? position.page : 1;
  useEffect(() => {
    if (position.scopeKey !== scopeKey) setPosition({ scopeKey, page: 1 });
  }, [scopeKey, position.scopeKey]);
  const conflictingFilters = (parsedSearch.isDraft && queueFilters.draft === "ready")
    || (parsedSearch.isConflict && queueFilters.conflict === "clean")
    || (queueFilters.checks !== "any" && parsedSearch.checks.length > 0 && !parsedSearch.checks.includes(queueFilters.checks));
  const inboxQuery = useQuery({
    queryKey: [...queryKeys.inbox, criteria, page],
    queryFn: () => apiClient.listInbox({ ...criteria, offset: (page - 1) * pageSize }),
    enabled: authenticated,
  });
  const involvedUnreadQuery = useQuery({
    queryKey: [...queryKeys.inbox, "involved-unread-alerts"],
    queryFn: () =>
      apiClient.listInbox({
        view: "involved",
        triage: "active",
        limit: 10,
        offset: 0,
        filters: JSON.stringify({ unread: true, sort: "updated" }),
      }),
    enabled: authenticated,
    staleTime: 15_000,
  });
  const orderedItems = useMemo(
    () => {
      if (conflictingFilters) return [];
      const items = inboxQuery.data?.items ?? [];
      return orderQueueItems(items, triageFilter, selectedView, queueSort);
    },
    [conflictingFilters, inboxQuery.data?.items, triageFilter, selectedView, queueSort],
  );
  const itemIds = useMemo(() => orderedItems.map((i) => i.id), [orderedItems]);
  const totalCount = conflictingFilters ? 0 : inboxQuery.data?.total ?? 0;
  const pageCount = Math.max(1, Math.ceil(totalCount / pageSize));
  useEffect(() => {
    if (inboxQuery.isSuccess && page > pageCount) setPosition({ scopeKey, page: pageCount });
  }, [scopeKey, page, pageCount, inboxQuery.isSuccess]);

  const tiles = useMemo(
    () => pinnedQuery.data?.tiles ?? [],
    [pinnedQuery.data?.tiles],
  );
  const repos = useMemo(() => reposQuery.data ?? [], [reposQuery.data]);
  const subscriptions = useMemo(
    () => subscriptionsQuery.data ?? [],
    [subscriptionsQuery.data],
  );

  useEffect(() => {
    // A queue waiting for authentication has no data yet. Preserve the current selection.
    if (inboxQuery.isPending) return;
    if (orderedItems.length === 0) {
      if (selectedItemId !== null) {
        markNextRouteReplace();
        setSelectedItemId(null);
      }
      return;
    }
    if (!selectedItemId || !orderedItems.some((i) => i.id === selectedItemId)) {
      const first = orderedItems[0];
      if (first) {
        // Newly listed PRs need an explicit click. Legacy queues retain auto-selection.
        markNextRouteReplace();
        setSelectedItemId(first.detail_pending !== undefined ? null : first.id);
      }
    }
  }, [orderedItems, selectedItemId, setSelectedItemId, inboxQuery.isPending]);

  const selectedItem = useMemo(
    () => orderedItems.find((i) => i.id === selectedItemId) ?? null,
    [orderedItems, selectedItemId],
  );

  useUrlRouting(selectedItem?.title ?? null);

  usePrRefresh(authenticated, repos, selectedRepoId, selectedItem, deliverRefresh);
  const pendingDetail = selectedItem?.detail_pending === true;
  const openQuery = useQuery({
    queryKey: ["open-pr", selectedItemId, selectedItem?.latest_revision, selectedItem?.updated_at],
    enabled: authenticated && pendingDetail,
    retry: false,
    gcTime: 0,
    queryFn: async ({signal}) => {
      const id = selectedItemId ?? "";
      const detail = await apiClient.openItem(id,signal);
      queryClient.setQueryData(queryKeys.itemDetail(id), detail);
      void queryClient.invalidateQueries({ queryKey: queryKeys.localLabels(detail.item.repo_id) });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: queryKeys.itemDiscussion(id) }),
        queryClient.invalidateQueries({ queryKey: queryKeys.itemDiff(id) }),
        queryClient.invalidateQueries({ queryKey: queryKeys.inbox }),
      ]);
      return detail;
    },
  });

  const detailQuery = useQuery({
    queryKey: queryKeys.itemDetail(selectedItemId ?? ""),
    queryFn: () => apiClient.getItemDetail(selectedItemId ?? ""),
    enabled: authenticated && !pendingDetail && selectedItemId !== null,
  });

  // Preserve the pre-read watermark while viewing an item so DiscussionTab can
  // highlight messages posted after the user's previous visit even after auto-marking read.
  const [viewingWatermark, setViewingWatermark] = useState<{
    itemId: string;
    lastSeenUpdatedAt: number | null;
  } | null>(null);
  const manuallyUnreadRef = useRef<Set<string>>(new Set());
  const autoMarkedReadKeyRef = useRef<string | null>(null);
  // When the unread-only filter is active, defer automatic mark-as-read until
  // the user leaves the active item so invalidating the inbox neither closes
  // the active PR nor cascades through subsequent mailing-list items.
  const deferredReadRef = useRef<{ itemId: string; markKey: string } | null>(
    null,
  );

  useEffect(() => {
    if (!selectedItem) {
      setViewingWatermark(null);
      return;
    }
    setViewingWatermark((prev) =>
      prev?.itemId === selectedItem.id
        ? prev
        : {
            itemId: selectedItem.id,
            lastSeenUpdatedAt: selectedItem.has_unread_updates
              ? (selectedItem.last_seen_updated_at ?? null)
              : null,
          },
    );
  }, [selectedItem]);

  const readStateMutation = useMutation({
    mutationFn: ({ itemId, read }: { itemId: string; read: boolean }) =>
      apiClient.setItemReadState(itemId, { read }),
    onSuccess: (_res, vars) => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(vars.itemId),
      });
    },
  });

  const handleSetReadState = useCallback(
    (itemId: string, read: boolean) => {
      if (deferredReadRef.current?.itemId === itemId) {
        deferredReadRef.current = null;
      }
      if (!read) {
        manuallyUnreadRef.current.add(itemId);
      } else {
        manuallyUnreadRef.current.delete(itemId);
        setViewingWatermark((prev) =>
          prev?.itemId === itemId ? { itemId, lastSeenUpdatedAt: null } : prev,
        );
      }
      readStateMutation.mutate({ itemId, read });
    },
    [readStateMutation],
  );

  useEffect(() => {
    const pending = deferredReadRef.current;
    if (
      pending &&
      (pending.itemId !== selectedItemId || queueFilters.unread !== "unread")
    ) {
      deferredReadRef.current = null;
      if (
        authenticated &&
        !manuallyUnreadRef.current.has(pending.itemId) &&
        autoMarkedReadKeyRef.current !== pending.markKey
      ) {
        autoMarkedReadKeyRef.current = pending.markKey;
        readStateMutation.mutate({ itemId: pending.itemId, read: true });
      }
    }
  }, [authenticated, selectedItemId, queueFilters.unread, readStateMutation]);

  useEffect(() => {
    if (!authenticated || !selectedItem || pendingDetail || !detailQuery.isSuccess) {
      return;
    }
    if (!selectedItem.has_unread_updates) {
      return;
    }
    if (manuallyUnreadRef.current.has(selectedItem.id)) {
      return;
    }
    const markKey = `${selectedItem.id}:${selectedItem.updated_at}:${selectedItem.message_or_comment_count}:${selectedItem.latest_revision}`;
    if (autoMarkedReadKeyRef.current === markKey) {
      return;
    }
    if (queueFilters.unread === "unread") {
      deferredReadRef.current = { itemId: selectedItem.id, markKey };
      return;
    }
    autoMarkedReadKeyRef.current = markKey;
    readStateMutation.mutate({ itemId: selectedItem.id, read: true });
  }, [
    authenticated,
    selectedItem,
    pendingDetail,
    detailQuery.isSuccess,
    queueFilters.unread,
    readStateMutation,
  ]);

  const discussionQuery = useQuery({
    queryKey: queryKeys.itemDiscussion(selectedItemId ?? ""),
    queryFn: () => apiClient.getItemDiscussion(selectedItemId ?? ""),
    enabled: authenticated && !pendingDetail && selectedItemId !== null,
  });

  const activePatchIndex = useUiStore((s) => s.activePatchIndex);
  const setActivePatchIndex = useUiStore((s) => s.setActivePatchIndex);
  const syncActivePatchIndex = useUiStore((s) => s.syncActivePatchIndex);
  const pendingCodeJump = useUiStore((s) => s.pendingCodeJump);

  const navigationTargets = useMemo(
    () => detailQuery.data?.navigation_targets ?? [],
    [detailQuery.data?.navigation_targets],
  );
  const detailRevision = detailQuery.data?.item.latest_revision ?? null;
  const activeDiffRevision =
    detailRevision ?? selectedItem?.latest_revision ?? null;

  const diffQuery = useQuery({
    queryKey: queryKeys.itemDiff(selectedItemId ?? "", activeDiffRevision),
    queryFn: () =>
      apiClient.getItemDiff(
        selectedItemId ?? "",
        activeDiffRevision ?? undefined,
      ),
    enabled:
      authenticated && !pendingDetail && selectedItemId !== null && activeDiffRevision !== null,
  });

  const activeRepoId = selectedItem?.repo_id ?? null;

  const recipesQuery = useQuery({
    queryKey: queryKeys.recipes(activeRepoId ?? ""),
    queryFn: () => apiClient.listRecipes(activeRepoId ?? ""),
    enabled: authenticated && activeRepoId !== null,
  });

  const buildsQuery = useQuery({
    queryKey: queryKeys.itemBuilds(selectedItemId ?? ""),
    queryFn: () => apiClient.listItemBuilds(selectedItemId ?? ""),
    enabled: authenticated && selectedItemId !== null,
  });

  const worktreesQuery = useQuery({
    queryKey: queryKeys.worktrees,
    queryFn: () => apiClient.listWorktrees(),
    enabled: authenticated,
  });

  const activeWorktree = useMemo(() => {
    if (!selectedItemId) {
      return null;
    }
    return (
      worktreesQuery.data?.worktrees.find((wt) => wt.item_id === selectedItemId) ??
      null
    );
  }, [selectedItemId, worktreesQuery.data?.worktrees]);

  const prepareWorktreeMutation = useMutation({
    mutationFn: (itemId: string) => apiClient.prepareWorktree(itemId),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.worktrees });
      notifySuccess(tr("已准备隔离 Worktree"));
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("准备 Worktree 失败"));
    },
  });

  const deleteWorktreeMutation = useMutation({
    mutationFn: (worktreeId: string) => apiClient.deleteWorktree(worktreeId),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.worktrees });
      if (selectedItemIdRef.current) {
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemBuilds(selectedItemIdRef.current),
        });
      }
      notifySuccess(tr("已清理本地 Worktree"));
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("清理 Worktree 失败"));
    },
  });

  const updateItemRoleMutation = useMutation({
    mutationFn: ({ itemId, role }: { itemId: string; role: ItemRole }) =>
      apiClient.updateItemRole(itemId, { role }),
    onSuccess: (_data, vars) => {
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(vars.itemId),
      });
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      notifySuccess(
        vars.role === "authored" ? tr("已切换为我提交的") : tr("已切换为待我评审"),
      );
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("切换角色失败"));
    },
  });

  const startBuildMutation = useMutation({
    mutationFn: ({ itemId, recipeId }: { itemId: string; recipeId: string }) =>
      apiClient.startBuild(itemId, { recipe_id: recipeId }),
    onSuccess: (_run, vars) => {
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemBuilds(vars.itemId),
      });
      void queryClient.invalidateQueries({ queryKey: queryKeys.worktrees });
      notifyInfo(tr("已启动构建验证"));
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("启动构建失败"));
    },
  });

  const cancelBuildMutation = useMutation({
    mutationFn: ({ runId }: { runId: string; itemId: string }) =>
      apiClient.cancelBuild(runId),
    onSuccess: (_run, vars) => {
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemBuilds(vars.itemId),
      });
      notifyInfo(tr("已请求取消构建"));
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("取消构建失败"));
    },
  });

  const resetPrepareWorktreeMutation = prepareWorktreeMutation.reset;
  const resetStartBuildMutation = startBuildMutation.reset;
  const resetCancelBuildMutation = cancelBuildMutation.reset;
  useEffect(() => {
    resetPrepareWorktreeMutation();
    resetStartBuildMutation();
    resetCancelBuildMutation();
  }, [
    selectedItemId,
    resetPrepareWorktreeMutation,
    resetStartBuildMutation,
    resetCancelBuildMutation,
  ]);

  const handleCreateRecipe = useCallback(
    async (payload: CreateBuildRecipeRequest) => {
      if (!activeRepoId) {
        return;
      }
      await apiClient.createRecipe(activeRepoId, payload);
      await queryClient.invalidateQueries({
        queryKey: queryKeys.recipes(activeRepoId),
      });
      notifySuccess(tr("已保存构建配方"));
    },
    [activeRepoId, notifySuccess, queryClient],
  );

  const handleUpdateRecipe = useCallback(
    async (recipeId: string, payload: UpdateBuildRecipeRequest) => {
      if (!activeRepoId) {
        return;
      }
      await apiClient.updateRecipe(recipeId, payload);
      await queryClient.invalidateQueries({
        queryKey: queryKeys.recipes(activeRepoId),
      });
      notifySuccess(tr("已更新构建配方"));
    },
    [activeRepoId, notifySuccess, queryClient],
  );

  const handleDeleteRecipe = useCallback(
    async (recipeId: string) => {
      if (!activeRepoId) {
        return;
      }
      await apiClient.deleteRecipe(recipeId);
      await queryClient.invalidateQueries({
        queryKey: queryKeys.recipes(activeRepoId),
      });
      notifySuccess(tr("已删除构建配方"));
    },
    [activeRepoId, notifySuccess, queryClient],
  );

  const handleAttachBuildToReply = useCallback(
    async (text: string, label: string) => {
      const item = selectedItem;
      if (!item) {
        return;
      }
      setAttachingBuildItemId(item.id);
      try {
        const saved = await enqueueDraftOperation(item.id, async () => {
          const { draft: existing } = await apiClient.getReplyDraft(item.id);
          let payload: SaveReplyDraftRequest;
          if (item.protocol === "mailing_list") {
            const quoteBlock = existing?.quote_block;
            let closingNote = existing?.closing_note;
            let manualBody: string;
            if (
              existing &&
              (existing.manual_body !== undefined ||
                existing.quote_block !== undefined ||
                existing.closing_note !== undefined)
            ) {
              manualBody = appendDraftNote(existing.manual_body ?? "", text);
            } else if (existing?.body_text) {
              const split = splitPersistedMlSections(existing.body_text);
              manualBody = appendDraftNote(split.manualBody, text);
              closingNote = split.closingNote || undefined;
            } else {
              manualBody = text.trim();
            }
            const bodyText = composeMailingListBody({
              quoteBlock: quoteBlock ?? "",
              manualBody,
              closingNote: closingNote ?? "",
            });
            payload = {
              target_revision: existing?.target_revision ?? item.latest_revision,
              target_message_id: existing?.target_message_id,
              reply_to_addr: existing?.reply_to_addr,
              subject: existing?.subject,
              to: existing?.to ?? [],
              cc: existing?.cc ?? [],
              body_text: bodyText,
              quote_block: quoteBlock,
              manual_body: manualBody,
              closing_note: closingNote,
              inline_comments: [],
              dismissed_inline_ids: [],
              trim_context: existing?.trim_context ?? true,
              trailers: existing?.trailers ?? [],
            };
          } else {
            payload = {
              target_revision: existing?.target_revision ?? item.latest_revision,
              to: [],
              cc: [],
              review_decision: existing?.review_decision ?? "comment",
              body_text: appendDraftNote(existing?.body_text ?? "", text),
              inline_comments: existing?.inline_comments ?? [],
              dismissed_inline_ids: existing?.dismissed_inline_ids ?? [],
              trim_context: false,
              trailers: [],
            };
          }
          return apiClient.saveReplyDraft(item.id, payload);
        });
        queryClient.setQueryData(queryKeys.itemDraft(item.id), {
          draft: saved.draft,
        });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemDraft(item.id),
        });
        if (selectedItemIdRef.current === item.id) {
          setActiveTab("reply");
        }
        notifySuccess(label);
      } catch (err) {
        notifyError(
          err instanceof Error ? err.message : tr("附加构建记录到回信草稿失败"),
        );
      } finally {
        setAttachingBuildItemId((prev) => (prev === item.id ? null : prev));
      }
    },
    [notifyError, notifySuccess, queryClient, selectedItem, setActiveTab],
  );

  const buildError =
    (startBuildMutation.error instanceof Error
      ? startBuildMutation.error.message
      : null) ??
    (cancelBuildMutation.error instanceof Error
      ? cancelBuildMutation.error.message
      : null) ??
    (prepareWorktreeMutation.error instanceof Error
      ? prepareWorktreeMutation.error.message
      : null) ??
    (buildsQuery.error instanceof Error ? buildsQuery.error.message : null);

  const prevNavScopeRef = useRef<{
    itemId: string | null;
    revision: string | null;
  }>({ itemId: selectedItemId, revision: detailRevision });

  // Reset patch/file index when switching items or revisions (taking priority over
  // target-count clamping), otherwise clamp if target count shrinks after a refresh.
  useEffect(() => {
    const prev = prevNavScopeRef.current;
    const scopeChanged =
      prev.itemId !== selectedItemId || prev.revision !== detailRevision;
    const revisionChanged =
      prev.itemId === selectedItemId &&
      prev.revision !== null &&
      detailRevision !== null &&
      prev.revision !== detailRevision;
    prevNavScopeRef.current = {
      itemId: selectedItemId,
      revision: detailRevision,
    };
    if (revisionChanged) {
      clearStaleItemState();
    }
    if (scopeChanged) {
      if (activePatchIndex !== 0) {
        setActivePatchIndex(0);
      }
      return;
    }
    if (navigationTargets.length === 0 && activePatchIndex !== 0) {
      setActivePatchIndex(0);
    } else if (
      navigationTargets.length > 0 &&
      activePatchIndex >= navigationTargets.length
    ) {
      setActivePatchIndex(navigationTargets.length - 1);
    }
  }, [
    selectedItemId,
    detailRevision,
    activePatchIndex,
    navigationTargets.length,
    setActivePatchIndex,
    clearStaleItemState,
  ]);

  useKeyboardShortcuts({
    itemIds,
    patchCount: navigationTargets.length,
  });

  const triageMutation = useMutation({
    mutationFn: ({
      itemId,
      action,
      snoozeUntil,
    }: {
      itemId: string;
      action: TriageAction;
      snoozeUntil?: number;
    }) =>
      apiClient.mutateTriage(itemId, {
        action,
        snooze_until: snoozeUntil,
      }),
    onSuccess: (_data, vars) => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      void queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(vars.itemId),
      });
      const label =
        vars.action === "archive"
          ? tr("已归档该条目")
          : vars.action === "snooze"
            ? tr("已标记为稍后处理")
            : vars.action === "mute"
              ? tr("已静音该线程")
              : tr("已恢复到活跃信箱");
      notifySuccess(label);
    },
    onError: (err) => {
      notifyError(err instanceof Error ? err.message : tr("操作失败"));
    },
  });

  const syncMutation = useMutation({
    mutationFn: async (repoIds: string[]) => {
      if (repoIds.length === 0) {
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: queryKeys.inbox }),
          queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos }),
          queryClient.invalidateQueries({ queryKey: queryKeys.repos }),
        ]);
        return { syncedCount: 0, totalTouched: 0, failures: [] as string[] };
      }
      const settled = await Promise.allSettled(
        repoIds.map((id) => syncRepository(id)),
      );
      let totalTouched = 0;
      const failures: string[] = [];
      for (let idx = 0; idx < settled.length; idx += 1) {
        const outcome = settled[idx]!;
        const repoId = repoIds[idx]!;
        if (outcome.status === "rejected") {
          const reason =
            outcome.reason instanceof Error
              ? outcome.reason.message
              : tr("未知错误");
          failures.push(`${repoId}: ${reason}`);
        } else if (outcome.value.status === "failed") {
          failures.push(
            `${repoId}: ${outcome.value.error ?? tr("未知错误")}`,
          );
        } else {
          totalTouched += outcome.value.items_touched;
        }
      }
      return {
        syncedCount: repoIds.length,
        totalTouched,
        failures,
      };
    },
    onSuccess: ({ syncedCount, totalTouched, failures }, repoIds) => {
      void queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
      void queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
      void queryClient.invalidateQueries({ queryKey: queryKeys.repos });
      void queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
      if (selectedItemIdRef.current) {
        void queryClient.invalidateQueries({
          queryKey: queryKeys.agentSuggestions(selectedItemIdRef.current),
        });
        void queryClient.invalidateQueries({
          queryKey: queryKeys.itemDetail(selectedItemIdRef.current),
        });
      }
      if (!failures.length && repoIds.some(id=>useRepoSync.getState().recent[id]?.status==="cancelled")) {
        pushToast({severity:"success",message:tr("已停止同步，保留已加载的条目"),dedupeKey:"sync"});
        return;
      }
      if (failures.length > 0) {
        logger.warn("sync", "one or more repository syncs failed", {
          failed_count: failures.length,
          total_repos: syncedCount,
        });
        pushToast({
          severity: "error",
          message:
            syncedCount === 1
              ? tr("同步失败：{0}", failures[0])
              : tr("部分仓库同步失败（{0}/{1}）：{2}", failures.length, syncedCount, failures.join("；")),
          dedupeKey: "sync",
        });
      } else {
        pushToast({
          severity: "success",
          message: (syncedCount === 1 && useRepoSync.getState().summary[repoIds[0] ?? ""])
            || (syncedCount > 0 ? tr("同步完成（更新 {0} 条）", totalTouched) : tr("已刷新队列")),
          dedupeKey: "sync",
        });
      }
    },
    onError: (err) => {
      pushToast({
        severity: "error",
        message: err instanceof Error ? err.message : tr("刷新失败"),
        dedupeKey: "sync",
      });
    },
  });

  const handleRefresh = useCallback(() => {
    if (!authenticated) {
      return;
    }
    const targetRepoIds =
      selectedRepoId !== null
        ? [selectedRepoId]
        : repos.map((repo) => repo.id);
    syncMutation.mutate(targetRepoIds);
  }, [authenticated, repos, selectedRepoId, syncMutation]);

  // Queue jump immediately and resolve reactively once the matching revision's
  // diff payload arrives (never firing false missing_file while loading or stale).
  const handleJumpToCode = useCallback(
    (anchor: CodeAnchor) => {
      jumpToCodeAnchor(anchor);
    },
    [jumpToCodeAnchor],
  );

  useEffect(() => {
    if (!pendingCodeJump || pendingCodeJump.anchor.itemId !== selectedItemId) {
      return;
    }
    if (diffQuery.isError) {
      clearPendingCodeJump();
      setCodeJumpNotice(
        tr("Diff 加载失败：{0}", diffQuery.error instanceof Error ? diffQuery.error.message : tr("未知错误")),
      );
      return;
    }
    const diffData = diffQuery.data ?? null;
    const resolution = resolveDiffAnchor(diffData, pendingCodeJump.anchor);
    if (
      resolution.status === "loading" ||
      resolution.status === "revision_mismatch"
    ) {
      return;
    }

    const { anchor } = pendingCodeJump;
    const revNote =
      anchor.sourceRevision && anchor.sourceRevision !== anchor.revision
        ? tr("（引用自历史版本 {0}）", anchor.sourceRevision)
        : "";

    if (resolution.status === "missing_file") {
      clearPendingCodeJump();
      setCodeJumpNotice(
        tr("未在当前版本 {0} 的改动中找到文件 {1}{2}", anchor.revision, anchor.filePath, revNote),
      );
      return;
    }

    const normPath = normalizeRepoPath(resolution.file.display_path);
    const navIdx = navigationTargets.findIndex((target) => {
      if (target.file_path) {
        return normalizeRepoPath(target.file_path) === normPath;
      }
      if (
        resolution.file.message_id &&
        target.message_id === resolution.file.message_id
      ) {
        return true;
      }
      if (
        resolution.file.patch_index !== undefined &&
        target.patch_index === resolution.file.patch_index
      ) {
        return true;
      }
      return false;
    });

    if (navIdx >= 0 && navIdx !== activePatchIndex) {
      syncActivePatchIndex(navIdx);
    }

    if (resolution.status === "missing_line") {
      clearPendingCodeJump();
      setCodeJumpNotice(
        tr("在 {0}（{1}）的当前改动 hunk 中未找到第 {2} 行{3}", resolution.file.display_path, anchor.revision, anchor.startLine, revNote),
      );
    }
  }, [
    activePatchIndex,
    clearPendingCodeJump,
    diffQuery.data,
    diffQuery.error,
    diffQuery.isError,
    navigationTargets,
    pendingCodeJump,
    selectedItemId,
    setCodeJumpNotice,
    syncActivePatchIndex,
  ]);

  const handleReplyToFloor = useCallback(
    (target: ReplyTarget) => {
      if (target.protocol === "github_pr" && target.threadId &&
        discussionQuery.data?.messages.some(m => m.thread_id === target.threadId && (m.review_id || m.diff_hunk))) {
        useUiStore.setState({ discussionViewMode: "tree", threadToFocus: target.threadId });
        setActiveTab("thread");
        return;
      }
      setReplyTarget(target);
      setActiveTab("reply");
    },
    [discussionQuery.data, setActiveTab, setReplyTarget],
  );

  const viewedMutation = useMutation({
    mutationFn: ({
      itemId,
      revision,
      filePath,
      viewed,
    }: {
      itemId: string;
      revision: string;
      filePath: string;
      viewed: boolean;
    }) =>
      apiClient.setFileViewed(itemId, {
        revision,
        file_path: filePath,
        viewed,
      }),
    onMutate: async (vars) => {
      const scopeKey = `${vars.itemId}:${vars.revision}`;
      inFlightViewedRef.current.set(
        scopeKey,
        (inFlightViewedRef.current.get(scopeKey) ?? 0) + 1,
      );
      const key = queryKeys.itemDiff(vars.itemId, vars.revision);
      await queryClient.cancelQueries({ queryKey: key });
      const prevData = queryClient.getQueryData<typeof diffQuery.data>(key);
      const previousViewed =
        prevData?.files.find((f) => f.display_path === vars.filePath)?.viewed ??
        !vars.viewed;
      queryClient.setQueryData(key, (old: typeof diffQuery.data) => {
        if (!old) {
          return old;
        }
        const files = old.files.map((f) =>
          f.display_path === vars.filePath ? { ...f, viewed: vars.viewed } : f,
        );
        return {
          ...old,
          files,
          viewed_count: files.filter((f) => f.viewed).length,
        };
      });
      return { key, scopeKey, filePath: vars.filePath, previousViewed };
    },
    onError: (err, _vars, ctx) => {
      // Roll back ONLY the failed file path so concurrent optimistic updates on
      // other files remain intact.
      if (ctx) {
        queryClient.setQueryData(ctx.key, (old: typeof diffQuery.data) => {
          if (!old) {
            return old;
          }
          const files = old.files.map((f) =>
            f.display_path === ctx.filePath
              ? { ...f, viewed: ctx.previousViewed }
              : f,
          );
          return {
            ...old,
            files,
            viewed_count: files.filter((f) => f.viewed).length,
          };
        });
      }
      notifyError(err instanceof Error ? err.message : tr("更新已阅状态失败"));
    },
    onSettled: (_data, _err, vars, ctx) => {
      if (ctx) {
        const remaining = (inFlightViewedRef.current.get(ctx.scopeKey) ?? 1) - 1;
        if (remaining <= 0) {
          inFlightViewedRef.current.delete(ctx.scopeKey);
        } else {
          inFlightViewedRef.current.set(ctx.scopeKey, remaining);
        }
        if (!hasInFlightViewedForItem(vars.itemId)) {
          void queryClient.invalidateQueries({
            queryKey: queryKeys.itemDiff(vars.itemId),
          });
          if (deferredViewedItemsRef.current.delete(vars.itemId)) {
            void queryClient.invalidateQueries({
              queryKey: queryKeys.itemDetail(vars.itemId),
            });
            void queryClient.invalidateQueries({
              queryKey: queryKeys.itemDiscussion(vars.itemId),
            });
          }
        }
      }
    },
  });

  const handleToggleViewed = useCallback(
    (revision: string, filePath: string, viewed: boolean) => {
      if (!selectedItemId) {
        return;
      }
      viewedMutation.mutate({
        itemId: selectedItemId,
        revision,
        filePath,
        viewed,
      });
    },
    [selectedItemId, viewedMutation],
  );

  const handleSignIn = async (secret: string) => {
    await apiClient.createSession(secret);
    autoReauthExhaustedRef.current = false;
    setSessionError(null);
    setAuthenticated(true);
    setAuthPromptOpen(false);
    await queryClient.invalidateQueries();
    notifySuccess(tr("已连接本地 corantod"));
  };

  const handleTriage = (
    itemId: string,
    action: TriageAction,
    snoozeUntil?: number,
  ) => {
    triageMutation.mutate({ itemId, action, snoozeUntil });
  };

  const handleCreateRepo = async (payload: CreateRepositoryRequest) => {
    const created = await apiClient.createRepo(payload);
    await queryClient.invalidateQueries({ queryKey: queryKeys.repos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
    if (created.protocol === "github_pr") {
      // Saving succeeded independently of the read-only first sync.
      void handleSyncRepo(created.id).catch((error: unknown) =>
        notifyError(error instanceof Error ? error.message : tr("仓库已添加，首次同步失败")),
      );
    } else {
      notifySuccess(tr("已添加仓库，请在订阅规则中选择邮件列表"));
    }
  };

  const handleUpdateRepo = async (
    repoId: string,
    payload: UpdateRepositoryRequest,
  ) => {
    await apiClient.updateRepo(repoId, payload);
    await queryClient.invalidateQueries({ queryKey: queryKeys.repos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
    notifySuccess(tr("已更新仓库配置"));
  };

  const handleDeleteRepo = async (repoId: string) => {
    await apiClient.deleteRepo(repoId);
    useRepoSync.getState().forget(repoId);
    await queryClient.invalidateQueries({ queryKey: queryKeys.repos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
    notifySuccess(tr("已删除仓库"));
  };

  const handleSyncRepo = async (repoId: string) => {
    const result = await syncRepository(repoId);
    await queryClient.invalidateQueries({ queryKey: queryKeys.repos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.pinnedRepos });
    await queryClient.invalidateQueries({ queryKey: queryKeys.inbox });
    if (selectedItemIdRef.current) {
      await queryClient.invalidateQueries({
        queryKey: queryKeys.agentSuggestions(selectedItemIdRef.current),
      });
      await queryClient.invalidateQueries({
        queryKey: queryKeys.itemDetail(selectedItemIdRef.current),
      });
    }
    if (result.status === "cancelled") {
      pushToast({severity:"success",message:tr("已停止同步，保留已加载的条目"),dedupeKey:"sync"});
      return;
    }
    if (result.status === "failed") {
      throw new Error(tr("同步失败：{0}", result.error ?? tr("未知错误")));
    }
    pushToast({
      severity: "success",
      message: useRepoSync.getState().summary[repoId] || tr("同步完成：更新 {0} 条记录", result.items_touched),
      dedupeKey: "sync",
    });
  };

  const handleCreateSubscription = async (
    payload: CreateSubscriptionRequest,
  ) => {
    await apiClient.createSubscription(payload);
    await queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
    notifySuccess(tr("已添加订阅"));
  };

  const handleToggleSubscription = async (sub: SubscriptionDto) => {
    await apiClient.updateSubscription(sub.id, { enabled: !sub.enabled });
    await queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
  };

  const handleDeleteSubscription = async (subId: string) => {
    await apiClient.deleteSubscription(subId);
    await queryClient.invalidateQueries({ queryKey: queryKeys.subscriptions });
    notifySuccess(tr("已删除订阅"));
  };

  const handleExportJson = async () => {
    const data = await apiClient.exportState();
    const blob = new Blob([JSON.stringify(data, null, 2)], {
      type: "application/json",
    });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = "coranto-backup.json";
    document.body.appendChild(link);
    link.click();
    link.remove();
    URL.revokeObjectURL(url);
    notifySuccess(tr("已导出 JSON 备份"));
  };

  const worktreeBuildStatus: WorktreeBuildStatus = useMemo(() => {
    const worktrees = worktreesQuery.data?.worktrees ?? [];
    const runs = buildsQuery.data?.runs ?? [];
    const latestRun = runs[0] ?? null;
    if (
      worktrees.some((wt) => wt.status === "error") ||
      latestRun?.status === "failed" ||
      latestRun?.status === "error"
    ) {
      return "failed";
    }
    if (
      prepareWorktreeMutation.isPending ||
      startBuildMutation.isPending ||
      worktrees.some(
        (wt) => wt.status === "preparing" || wt.status === "removing",
      ) ||
      runs.some((run) => run.status === "running")
    ) {
      return "running";
    }
    if (
      worktrees.some((wt) => wt.status === "ready") ||
      latestRun?.status === "passed"
    ) {
      return "ready";
    }
    return "idle";
  }, [
    buildsQuery.data?.runs,
    prepareWorktreeMutation.isPending,
    startBuildMutation.isPending,
    worktreesQuery.data?.worktrees,
  ]);
  const { recent, pending, progress } = useRepoSync();
  const scope = repos.filter((repo) => !selectedRepoId || repo.id === selectedRepoId);
  const syncingRepo = scope.find((repo) => progress[repo.id]);
  const isSyncing =
    Boolean(syncingRepo) || scope.some((repo) => pending[repo.id]) || syncMutation.isPending || tiles.some((tile) => tile.sync_status === "running");

  return (
    <>
    <div className="viewport-notice">
      {tr("建议将窗口扩大至至少 1024 × 640，或缩小浏览器缩放比例，以完整显示工作台。")}
    </div>
    <UpdateProvider enabled={authenticated}>
    <div className="ambient-wash flex flex-1 min-h-0 w-full overflow-hidden p-2 gap-2">
      <IconRail
        worktreeBuildStatus={worktreeBuildStatus}
        canPrepareSeries={selectedItem?.protocol === "mailing_list"}
      />

      {settingsOpen ? (
        <SettingsPage
          repos={repos}
          subscriptions={subscriptions}
          onCreateRepo={handleCreateRepo}
          onUpdateRepo={handleUpdateRepo}
          onDeleteRepo={handleDeleteRepo}
          onSyncRepo={handleSyncRepo}
          onCreateSubscription={handleCreateSubscription}
          onToggleSubscription={handleToggleSubscription}
          onDeleteSubscription={handleDeleteSubscription}
          onExportJson={handleExportJson}
        />
      ) : workbenchOpen ? <Workbench repos={repos} /> : (
        <>
          <QueueDrawer
            tiles={tiles}
            repos={repos}
            items={orderedItems}
            total={totalCount}
            pageSize={pageSize}
            onPageSizeChange={setPageSize}
            progress={syncingRepo
              ? [scope.length > 1 ? syncingRepo.display_name : "", progress[syncingRepo.id]].filter(Boolean).join(" · ")
              : undefined}
            page={page}
            pageCount={pageCount}
            onPageChange={(target) => setPosition({ scopeKey, page: target })}
            isLoading={authenticated && inboxQuery.isLoading}
            isSyncing={isSyncing}
            errorMessage={
              inboxQuery.error instanceof Error ? inboxQuery.error.message : null
            }
            onTriage={handleTriage}
            onSetReadState={handleSetReadState}
            onRefresh={handleRefresh}
          />

          {pendingDetail && selectedItem?.cached_revision && !openQuery.isSuccess ? (
            <CachedPrPreview
              key={selectedItem.id}
              item={selectedItem}
              revision={selectedItem.cached_revision}
              error={openQuery.error}
              retry={() => void openQuery.refetch()}
            />
          ) : pendingDetail && (!detailQuery.data || openQuery.isError) ? (
            <main className="flex-1 min-w-0 rounded-xl border border-black/10 bg-white/70 grid place-items-center">
              <div role="status" className="space-y-3 text-center max-w-lg px-6">
                <div className="text-ui-meta text-[#606067]">{selectedItem?.repo_slug} · #{selectedItem?.pr_number}</div>
                <h2 className="font-semibold">{selectedItem?.title}</h2>
                {openQuery.isError ? (
                  <>
                    <p className="text-[#CF222E] break-words">{openQuery.error.message}</p>
                    <button className="text-[#0071E3]" onClick={() => void openQuery.refetch()}>{tr("重试加载")}</button>
                  </>
                ) : <p className="text-[#606067]">{tr("正在加载讨论和 Diff…")}</p>}
              </div>
            </main>
          ) : <MainCanvas
            emptyState={!reposQuery.isSuccess || orderedItems.length ? undefined
              : !repos.length ? "setup"
              : scope.some((repo) => recent[repo.id]?.status === "failed") ? "failed"
              : scope.length && scope.every((repo) => repo.protocol === "github_pr") ? "github" : "empty"}
            selectedItem={selectedItem}
            detail={detailQuery.data ?? null}
            discussion={discussionQuery.data ?? null}
            diff={diffQuery.data ?? null}
            navigationTargets={navigationTargets}
            recipes={recipesQuery.data ?? []}
            buildRuns={buildsQuery.data?.runs ?? []}
            worktree={activeWorktree}
            worktreeList={worktreesQuery.data ?? null}
            availableItems={orderedItems}
            isDetailLoading={detailQuery.isLoading}
            isDiscussionLoading={discussionQuery.isLoading}
            isDiffLoading={diffQuery.isLoading}
            isBuildsLoading={buildsQuery.isLoading}
            isStartingBuild={startBuildMutation.isPending}
            isCancellingBuild={cancelBuildMutation.isPending}
            isPreparingWorktree={prepareWorktreeMutation.isPending}
            deletingWorktreeId={
              deleteWorktreeMutation.isPending
                ? deleteWorktreeMutation.variables ?? null
                : null
            }
            isUpdatingItemRole={updateItemRoleMutation.isPending}
            onSetReadState={handleSetReadState}
            lastSeenUpdatedAt={
              selectedItem && viewingWatermark?.itemId === selectedItem.id
                ? viewingWatermark.lastSeenUpdatedAt
                : null
            }
            discussionError={
              discussionQuery.error instanceof Error
                ? discussionQuery.error.message
                : null
            }
            diffError={
              diffQuery.error instanceof Error ? diffQuery.error.message : null
            }
            buildError={buildError}
            isSyncing={isSyncing}
            onRefresh={handleRefresh}
            onJumpToCode={handleJumpToCode}
            onReplyToFloor={handleReplyToFloor}
            onToggleViewed={handleToggleViewed}
            onPrepareWorktree={() => {
              if (selectedItemId) {
                prepareWorktreeMutation.mutate(selectedItemId);
              }
            }}
            onDeleteWorktree={(worktreeId) => {
              deleteWorktreeMutation.mutate(worktreeId);
            }}
            onUpdateItemRole={(itemId, role) => {
              updateItemRoleMutation.mutate({ itemId, role });
            }}
            onStartBuild={(recipeId) => {
              if (selectedItemId) {
                startBuildMutation.mutate({ itemId: selectedItemId, recipeId });
              }
            }}
            onCancelBuild={(runId) => {
              if (selectedItemId) {
                cancelBuildMutation.mutate({ runId, itemId: selectedItemId });
              }
            }}
            onCreateRecipe={handleCreateRecipe}
            onUpdateRecipe={handleUpdateRecipe}
            onDeleteRecipe={handleDeleteRecipe}
            onAttachBuildToReply={handleAttachBuildToReply}
            isAttachingBuildToReply={attachingBuildItemId === selectedItemId}
          />}
        </>
      )}

      <CommandPalette items={orderedItems} repos={repos} onRefresh={handleRefresh} />
      <ShortcutsModal />
      <SeriesPrepModal
        key={selectedItem?.id ?? "none"}
        open={publishPlaceholderOpen}
        item={selectedItem}
        onClose={() => setPublishPlaceholderOpen(false)}
        onNotify={(msg) => notifySuccess(msg)}
      />
      {initialConnectionError && (
        <div className="fixed inset-0 z-50 bg-black/[0.16] backdrop-blur-sm flex items-center justify-center p-4">
          <div
            role="alertdialog"
            aria-modal="true"
            aria-label={tr("连接守护进程失败")}
            className="raycast-glass animate-pop w-full max-w-[400px] rounded-[14px] p-6"
          >
            <div className="flex items-center gap-2.5">
              <BrandAppIcon
                className="w-[30px] h-[30px] rounded-[8px] shadow-[0_2px_6px_rgba(0,0,0,0.16)] shrink-0"
                aria-label="Coranto"
              />
              <h2 className="text-[15px] font-semibold text-[#1D1D1F]">
                {tr("无法连接本地 corantod")}
              </h2>
            </div>
            <p className="mt-2.5 text-[12.5px] text-[#6E6E73] leading-[1.55]">
              {initialConnectionError}
            </p>
            <button
              type="button"
              className="mt-5 w-full h-[36px] rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[13px] font-medium cursor-pointer"
              onClick={() => {
                autoReauthExhaustedRef.current = false;
                setSessionError(null);
                void sessionQuery.refetch();
              }}
            >
              {tr("重试连接")}
            </button>
          </div>
        </div>
      )}
      {authPromptOpen && !initialConnectionError && (
        <AuthGate onSignIn={handleSignIn} />
      )}
      <Toast>
        {authenticated && (
          <UnreadUpdatesToast
            items={involvedUnreadQuery.data?.items ?? []}
            total={involvedUnreadQuery.data?.total ?? 0}
            selectedItemId={selectedItemId}
            onOpenItem={(item) => {
              useUiStore.getState().setSelectedView("involved");
              useUiStore.getState().setSelectedRepoId(null);
              useUiStore.getState().setTriageFilter("active");
              setSelectedItemId(item.id);
              setActiveTab("thread");
            }}
            onViewAllUnread={() => {
              useUiStore.getState().setSelectedView("involved");
              useUiStore.getState().setSelectedRepoId(null);
              useUiStore.getState().setTriageFilter("active");
              useUiStore.getState().setQueueFilters({ unread: "unread" });
            }}
            onMarkAllRead={(itemIds) => {
              for (const id of itemIds) {
                handleSetReadState(id, true);
              }
            }}
          />
        )}
        {authenticated && <TaskProgress repos={repos} items={orderedItems} opening={openQuery.isFetching ? selectedItem : undefined} />}
      </Toast>
    </div>
    </UpdateProvider>
    </>
  );
}

export default App;
