import { tr } from "../i18n";
import { useEffect, useMemo, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  CheckCircle2,
  FileText,
  ListOrdered,
  Play,
  Plus,
  Send,
  ShieldCheck,
  Trash2,
  Users,
  X,
} from "lucide-react";
import type {
  CheckpatchSeverity,
  InboxItemSummaryDto,
  OutboundMailDeliveryDto,
  OutboundMailTransport,
  OutboundPayloadDto,
  PreSendValidationOptionsDto,
  SeriesCheckpatchResponse,
  SeriesCommitDto,
  SeriesMaintainersResponse,
  SeriesPreflightResponse,
  SeriesPrepResponse,
  SeriesToolStatusDto,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import {
  OutboundConfirmModal,
  type OutboundConfirmExecutionInput,
  type OutboundPreflightSnapshot,
} from "./OutboundConfirmModal";
import { MailDeliveryHistory } from "./OutboundHistorySection";

type PrepSection =
  | "cover"
  | "reorder"
  | "maintainers"
  | "checkpatch"
  | "preflight";

interface ChangelogRow {
  id: string;
  version: string;
  notes: string;
}

interface SeriesConfirmSession {
  mode: "send" | "resume";
  payload: OutboundPayloadDto;
  originalPayload?: OutboundPayloadDto;
  options: PreSendValidationOptionsDto;
  preflight: OutboundPreflightSnapshot;
  transport: OutboundMailTransport;
  resumeDeliveryId?: string;
}

const DEFAULT_SERIES_VALIDATION_OPTIONS: PreSendValidationOptionsDto = {
  allow_human_signed_off_by: false,
  allow_human_tested_by: false,
};

interface SeriesPrepModalProps {
  open: boolean;
  item: InboxItemSummaryDto | null;
  onClose: () => void;
  onNotify?: (message: string) => void;
}

const SECTION_ITEMS: ReadonlyArray<{
  id: PrepSection;
  label: string;
  Icon: typeof FileText;
}> = [
  { id: "cover", label: "Cover Letter", Icon: FileText },
  { id: "reorder", get label() { return tr("调序 (↑/↓)"); }, Icon: ListOrdered },
  { id: "maintainers", get label() { return tr("收件人解析"); }, Icon: Users },
  { id: "checkpatch", label: "Checkpatch", Icon: AlertTriangle },
  { id: "preflight", get label() { return tr("预检 Dry-Run"); }, Icon: ShieldCheck },
];

let nextChangelogRowId = 1;
function createChangelogRow(version: string, notes: string): ChangelogRow {
  const id = `cl-${nextChangelogRowId}`;
  nextChangelogRowId += 1;
  return { id, version, notes };
}

/**
 * Splits recipient textarea content strictly on newlines so quoted RFC 5322
 * display names like `"Doe, Alice" <alice@example.com>` stay intact and a
 * comma-separated line cannot silently multiply recipients.
 */
function splitRecipients(raw: string): string[] {
  return raw
    .split(/\r?\n/)
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

function extractNormalizedEmail(addr: string): string {
  const trimmed = addr.trim();
  const lt = trimmed.indexOf("<");
  const gt = trimmed.lastIndexOf(">");
  if (lt !== -1 && gt > lt) {
    return trimmed.slice(lt + 1, gt).trim().toLowerCase();
  }
  return trimmed.toLowerCase();
}

function mergeUnique(
  existing: ReadonlyArray<string>,
  incoming: ReadonlyArray<string>,
): string[] {
  const seen = new Set(existing.map(extractNormalizedEmail));
  const out = [...existing];
  for (const addr of incoming) {
    const key = extractNormalizedEmail(addr);
    if (!seen.has(key)) {
      seen.add(key);
      out.push(addr);
    }
  }
  return out;
}

function countLongLines(body: string): number {
  let count = 0;
  for (const line of body.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (
      !trimmed.includes(" ") &&
      (trimmed.startsWith("http://") || trimmed.startsWith("https://"))
    ) {
      continue;
    }
    if ([...line].length > 72) {
      count += 1;
    }
  }
  return count;
}

function severityBadgeClass(severity: CheckpatchSeverity): string {
  switch (severity) {
    case "error":
      return "bg-[#FFF1F0] text-[#CF222E] border-[#CF222E]/20";
    case "warning":
      return "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/25";
    case "check":
      return "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/20";
  }
}

function ToolStatusPill({
  name,
  status,
}: {
  name: string;
  status: SeriesToolStatusDto;
}) {
  return (
    <span
      title={status.reason ?? (status.available ? tr("{0} 可用", name) : tr("{0} 不可用", name))}
      className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] border ${
        status.available
          ? "bg-[#F2FBF4] text-[#1A7F37] border-[#34C759]/25"
          : "bg-[#F5F5F7] text-[#6E6E73] border-black/[0.08]"
      }`}
    >
      <span
        className={`w-[6px] h-[6px] rounded-full ${
          status.available ? "bg-[#34C759]" : "bg-[#AEAEB2]"
        }`}
      />
      <span className="font-mono-code">{name}</span>
      <span>{status.available ? tr("就绪") : tr("不可用")}</span>
    </span>
  );
}

export function SeriesPrepModal({
  open,
  item,
  onClose,
  onNotify,
}: SeriesPrepModalProps) {
  const queryClient = useQueryClient();
  const [section, setSection] = useState<PrepSection>("cover");

  const [subject, setSubject] = useState("");
  const [version, setVersion] = useState(1);
  const [baseRef, setBaseRef] = useState("");
  const [body72, setBody72] = useState("");
  const [toText, setToText] = useState("");
  const [ccText, setCcText] = useState("");
  const [changelog, setChangelog] = useState<ChangelogRow[]>([]);
  const [orderedCommits, setOrderedCommits] = useState<SeriesCommitDto[]>([]);
  const [reorderDirty, setReorderDirty] = useState(false);
  const [coverDirty, setCoverDirty] = useState(false);

  const [maintainers, setMaintainers] =
    useState<SeriesMaintainersResponse | null>(null);
  const [checkpatch, setCheckpatch] =
    useState<SeriesCheckpatchResponse | null>(null);
  const [preflight, setPreflight] = useState<SeriesPreflightResponse | null>(
    null,
  );
  const [confirmSession, setConfirmSession] =
    useState<SeriesConfirmSession | null>(null);
  const [lastDelivery, setLastDelivery] =
    useState<OutboundMailDeliveryDto | null>(null);
  const [resumingDeliveryId, setResumingDeliveryId] = useState<string | null>(
    null,
  );
  const [statusError, setStatusError] = useState<string | null>(null);
  const [statusNotice, setStatusNotice] = useState<string | null>(null);

  const hydratedItemIdRef = useRef<string | null>(null);
  const activeItemIdRef = useRef<string>("");

  const isMailingList = item?.protocol === "mailing_list";
  const itemId = item?.id ?? "";
  activeItemIdRef.current = itemId;

  const prepQuery = useQuery<SeriesPrepResponse>({
    queryKey: queryKeys.seriesPrep(itemId),
    queryFn: () => apiClient.getSeriesPrep(itemId),
    enabled: open && isMailingList && itemId.length > 0,
  });

  const deliveriesQuery = useQuery<OutboundMailDeliveryDto[]>({
    queryKey: queryKeys.outboundMailDeliveries(itemId),
    queryFn: () => apiClient.listItemOutboundMailDeliveries(itemId),
    enabled: open && isMailingList && itemId.length > 0,
    retry: false,
  });

  // Reset ALL draft, commit, and diagnostic state immediately on item switch
  // so stale data from item A can never be edited or saved into item B.
  useEffect(() => {
    hydratedItemIdRef.current = null;
    setSubject("");
    setVersion(1);
    setBaseRef("");
    setBody72("");
    setToText("");
    setCcText("");
    setChangelog([]);
    setOrderedCommits([]);
    setReorderDirty(false);
    setCoverDirty(false);
    setMaintainers(null);
    setCheckpatch(null);
    setPreflight(null);
    setConfirmSession(null);
    setLastDelivery(null);
    setResumingDeliveryId(null);
    setStatusError(null);
    setStatusNotice(null);
    setSection("cover");
  }, [itemId]);

  useEffect(() => {
    const data = prepQuery.data;
    if (
      !data ||
      data.item_id !== itemId ||
      hydratedItemIdRef.current === data.item_id
    ) {
      return;
    }
    hydratedItemIdRef.current = data.item_id;
    setSubject(data.cover_letter.subject);
    setVersion(data.cover_letter.version);
    setBaseRef(data.cover_letter.base_ref ?? "");
    setBody72(data.cover_letter.body_72col);
    setToText(data.cover_letter.to.join("\n"));
    setCcText(data.cover_letter.cc.join("\n"));
    setChangelog(
      data.cover_letter.changelog.map((c) => createChangelogRow(c.version, c.notes)),
    );
    setOrderedCommits(data.commits);
    setReorderDirty(false);
    setCoverDirty(false);
  }, [itemId, prepQuery.data]);

  const isHydratedForItem =
    prepQuery.data?.item_id === itemId && !prepQuery.isError;
  const worktreeAvailable =
    isHydratedForItem && (prepQuery.data?.worktree_available ?? false);
  const b4Available =
    worktreeAvailable && Boolean(prepQuery.data?.tools.b4.available);
  const longLineCount = useMemo(() => countLongLines(body72), [body72]);
  const deliveries = deliveriesQuery.data ?? [];

  // Gate 3: any edit to cover letter, recipients, version, base ref, or commit
  // ordering immediately invalidates any prior series preflight / send modal.
  const invalidateSeriesPreflight = () => {
    setPreflight(null);
    setConfirmSession((prev) => (prev?.mode === "send" ? null : prev));
  };

  const buildCoverPayload = () => ({
    subject,
    version,
    body_72col: body72,
    changelog: changelog.map(({ version: v, notes }) => ({ version: v, notes })),
    to: splitRecipients(toText),
    cc: splitRecipients(ccText),
    trailers: prepQuery.data?.cover_letter.trailers ?? [],
    base_ref: baseRef.trim().length > 0 ? baseRef.trim() : undefined,
  });

  const saveCoverMutation = useMutation({
    mutationFn: async (targetItemId: string) => ({
      targetItemId,
      res: await apiClient.saveCoverLetter(targetItemId, buildCoverPayload()),
    }),
    onSuccess: ({ targetItemId, res }) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setCoverDirty(false);
      setStatusError(null);
      const msg =
        res.line_warnings.length > 0
          ? tr("已保存草稿（audit #{0}，{1} 行超过 72 列）", res.audit_id, res.line_warnings.length)
          : tr("已保存 Cover Letter 草稿（audit #{0}）", res.audit_id);
      setStatusNotice(msg);
      onNotify?.(msg);
      void queryClient.invalidateQueries({
        queryKey: queryKeys.seriesPrep(targetItemId),
      });
    },
    onError: (err, targetItemId) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setStatusNotice(null);
      setStatusError(err instanceof Error ? err.message : tr("保存失败"));
    },
  });

  const reorderMutation = useMutation({
    mutationFn: async ({
      targetItemId,
      oids,
    }: {
      targetItemId: string;
      oids: string[];
    }) => ({
      targetItemId,
      res: await apiClient.reorderSeries(targetItemId, {
        ordered_oids: oids,
        base_commit: baseRef.trim().length > 0 ? baseRef.trim() : undefined,
      }),
    }),
    onSuccess: ({ targetItemId, res }) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setStatusError(null);
      setOrderedCommits(res.commits);
      setReorderDirty(false);
      invalidateSeriesPreflight();
      const b4Note = res.b4_prep_detected ? tr("，检测到 b4 prep") : "";
      const msg = tr("已完成调序（{0}{1}，audit #{2}）", res.method, b4Note, res.audit_id);
      setStatusNotice(msg);
      onNotify?.(msg);
      void queryClient.invalidateQueries({
        queryKey: queryKeys.seriesPrep(targetItemId),
      });
    },
    onError: (err, vars) => {
      if (activeItemIdRef.current !== vars.targetItemId) {
        return;
      }
      setStatusNotice(null);
      setStatusError(err instanceof Error ? err.message : tr("调序失败"));
    },
  });

  const maintainersMutation = useMutation({
    mutationFn: async (targetItemId: string) => ({
      targetItemId,
      res: await apiClient.runSeriesMaintainers(targetItemId, {
        base_commit: baseRef.trim().length > 0 ? baseRef.trim() : undefined,
      }),
    }),
    onSuccess: ({ targetItemId, res }) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setStatusError(null);
      setMaintainers(res);
      if (!res.available) {
        setStatusNotice(res.reason ?? tr("get_maintainer.pl 不可用"));
      } else {
        setStatusNotice(
          tr("已解析 {0} 位 To、{1} 位 Cc 收件人", res.to.length, res.cc.length),
        );
      }
    },
    onError: (err, targetItemId) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setStatusNotice(null);
      setStatusError(err instanceof Error ? err.message : tr("解析收件人失败"));
    },
  });

  const checkpatchMutation = useMutation({
    mutationFn: async (targetItemId: string) => ({
      targetItemId,
      res: await apiClient.runSeriesCheckpatch(targetItemId, {
        base_commit: baseRef.trim().length > 0 ? baseRef.trim() : undefined,
      }),
    }),
    onSuccess: ({ targetItemId, res }) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setStatusError(null);
      setCheckpatch(res);
      if (!res.available) {
        setStatusNotice(res.reason ?? tr("checkpatch.pl 不可用"));
      } else {
        setStatusNotice(
          tr("已检查 {0} 个补丁：{1} error / {2} warning / {3} check", res.patches_checked, res.error_count, res.warning_count, res.check_count),
        );
      }
    },
    onError: (err, targetItemId) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      setStatusNotice(null);
      setStatusError(err instanceof Error ? err.message : tr("checkpatch 运行失败"));
    },
  });

  const preflightMutation = useMutation({
    mutationFn: async ({
      targetItemId,
      saveBeforeRun,
      openConfirmAfter,
    }: {
      targetItemId: string;
      saveBeforeRun: boolean;
      openConfirmAfter?: boolean;
    }) => {
      if (saveBeforeRun) {
        await apiClient.saveCoverLetter(targetItemId, buildCoverPayload());
      }
      const res = await apiClient.runSeriesPreflight(targetItemId, {
        base_commit: baseRef.trim().length > 0 ? baseRef.trim() : undefined,
        include_maintainers: true,
        include_checkpatch: true,
      });
      return { targetItemId, saveBeforeRun, openConfirmAfter: Boolean(openConfirmAfter), res };
    },
    onSuccess: ({ targetItemId, saveBeforeRun, openConfirmAfter, res }) => {
      if (activeItemIdRef.current !== targetItemId) {
        return;
      }
      if (saveBeforeRun) {
        setCoverDirty(false);
        void queryClient.invalidateQueries({
          queryKey: queryKeys.seriesPrep(targetItemId),
        });
      }
      setStatusError(null);
      setPreflight(res);
      if (res.maintainers) {
        setMaintainers(res.maintainers);
      }
      if (res.checkpatch) {
        setCheckpatch(res.checkpatch);
      }
      const savedPrefix = saveBeforeRun ? tr("已自动保存草稿，") : "";
      setStatusNotice(
        res.ok
          ? tr("{0}Dry-Run 预检通过，audit #{1}", savedPrefix, res.dry_run_audit_id)
          : tr("{0}Dry-Run 预检发现 {1} 项错误，audit #{2}", savedPrefix, res.errors.length, res.dry_run_audit_id),
      );
      if (openConfirmAfter) {
        setConfirmSession({
          mode: "send",
          payload: res.payload,
          options: DEFAULT_SERIES_VALIDATION_OPTIONS,
          preflight: {
            ok: res.ok,
            payload_sha256: res.payload_sha256,
            dry_run_audit_id: res.dry_run_audit_id,
            errors: res.errors,
            warnings: res.warnings,
          },
          transport: "git_send_email",
        });
      }
    },
    onError: (err, vars) => {
      if (activeItemIdRef.current !== vars.targetItemId) {
        return;
      }
      setStatusNotice(null);
      setStatusError(err instanceof Error ? err.message : tr("预检失败"));
    },
  });

  const handleOpenSeriesSendConfirm = () => {
    if (!isHydratedForItem || !worktreeAvailable || preflightMutation.isPending) {
      return;
    }
    if (preflight && !coverDirty && !reorderDirty) {
      setConfirmSession({
        mode: "send",
        payload: preflight.payload,
        options: DEFAULT_SERIES_VALIDATION_OPTIONS,
        preflight: {
          ok: preflight.ok,
          payload_sha256: preflight.payload_sha256,
          dry_run_audit_id: preflight.dry_run_audit_id,
          errors: preflight.errors,
          warnings: preflight.warnings,
        },
        transport: "git_send_email",
      });
      return;
    }
    preflightMutation.mutate({
      targetItemId: itemId,
      saveBeforeRun: coverDirty,
      openConfirmAfter: true,
    });
  };

  const handleOpenSeriesResumeConfirm = async (
    delivery: OutboundMailDeliveryDto,
  ) => {
    setResumingDeliveryId(delivery.id);
    setStatusError(null);
    try {
      const res = await apiClient.resumeOutboundMailPreflight(delivery.id, {
        options: DEFAULT_SERIES_VALIDATION_OPTIONS,
      });
      setConfirmSession({
        mode: "resume",
        payload: res.unsent_payload,
        originalPayload: res.original_payload,
        options: DEFAULT_SERIES_VALIDATION_OPTIONS,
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
      setStatusError(
        err instanceof Error ? err.message : tr("准备续发预检失败"),
      );
    } finally {
      setResumingDeliveryId(null);
    }
  };

  const handleExecuteSeriesConfirmed = async ({
    approvalToken,
    transport,
  }: OutboundConfirmExecutionInput): Promise<void> => {
    const session = confirmSession;
    if (!session) {
      throw new Error(tr("确认会话已失效，请重新预检"));
    }
    if (session.mode === "resume") {
      if (!session.resumeDeliveryId || !session.originalPayload) {
        throw new Error(tr("缺少原始系列载荷或投递 ID"));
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
        setLastDelivery(res.delivery);
        setConfirmSession(null);
        const msg = tr("续发完成：{0}（{1}/{2} 已发送）", res.delivery.status, res.delivery.sent_count, res.delivery.total_messages);
        setStatusNotice(msg);
        onNotify?.(msg);
      } finally {
        void queryClient.invalidateQueries({
          queryKey: queryKeys.outboundMailDeliveries(itemId),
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
      setLastDelivery(res.delivery);
      setConfirmSession(null);
      const msg = tr("补丁系列发送结束：{0}（{1}/{2} 已发送）", res.delivery.status, res.delivery.sent_count, res.delivery.total_messages);
      setStatusNotice(msg);
      onNotify?.(msg);
    } finally {
      void queryClient.invalidateQueries({
        queryKey: queryKeys.outboundMailDeliveries(itemId),
      });
    }
  };

  if (!open) {
    return null;
  }

  const moveCommit = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= orderedCommits.length) {
      return;
    }
    const next = [...orderedCommits];
    const current = next[index];
    const swap = next[target];
    if (!current || !swap) {
      return;
    }
    next[index] = swap;
    next[target] = current;
    setOrderedCommits(
      next.map((c, idx) => ({
        ...c,
        index: idx + 1,
        total: next.length,
      })),
    );
    setReorderDirty(true);
    invalidateSeriesPreflight();
  };

  const applyMaintainersToDraft = () => {
    if (!maintainers || !maintainers.available) {
      return;
    }
    const nextTo = mergeUnique(
      splitRecipients(toText),
      maintainers.to.map((r) => r.formatted),
    );
    const nextCc = mergeUnique(
      splitRecipients(ccText),
      maintainers.cc.map((r) => r.formatted),
    );
    setToText(nextTo.join("\n"));
    setCcText(nextCc.join("\n"));
    setCoverDirty(true);
    invalidateSeriesPreflight();
    setStatusNotice(tr("已将解析出的 To/Cc 合并至 Cover Letter 草稿"));
  };

  const addChangelogRow = () => {
    const nextVersion =
      changelog.length === 0
        ? `v${Math.max(2, version)}`
        : `v${Math.max(1, version - changelog.length)}`;
    setChangelog((prev) => [...prev, createChangelogRow(nextVersion, "")]);
    setCoverDirty(true);
    invalidateSeriesPreflight();
  };

  const updateChangelogRow = (
    rowId: string,
    patch: Partial<Pick<ChangelogRow, "version" | "notes">>,
  ) => {
    setChangelog((prev) =>
      prev.map((row) => (row.id === rowId ? { ...row, ...patch } : row)),
    );
    setCoverDirty(true);
    invalidateSeriesPreflight();
  };

  const removeChangelogRow = (rowId: string) => {
    setChangelog((prev) => prev.filter((row) => row.id !== rowId));
    setCoverDirty(true);
    invalidateSeriesPreflight();
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/[0.18] flex items-center justify-center p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={tr("发包与 Cover Letter 编排")}
        className="raycast-glass animate-pop w-full max-w-[1040px] max-h-[88vh] rounded-[14px] flex flex-col overflow-hidden"
      >
        <div className="px-5 py-3.5 hairline-b flex items-center justify-between gap-4 shrink-0 bg-white/75">
          <div className="min-w-0">
            <h2 className="text-[14.5px] font-semibold text-[#1D1D1F] truncate">
              {tr("发包与 Cover Letter 编排")}
            </h2>
            <p className="text-[11.5px] text-[#6E6E73] truncate mt-0.5">
              {item
                ? `${item.external_id} · ${item.title}`
                : tr("请先选择一条 Mailing List 补丁系列")}
            </p>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <span className="text-[11px] px-2 py-0.5 rounded-full bg-[#F5F5F7] text-[#6E6E73] border border-black/[0.06]">
              {tr("人工确认后发信")}
            </span>
            <button
              type="button"
              aria-label={tr("关闭发包弹窗")}
              className="text-[#86868B] hover:text-[#1D1D1F] p-1 rounded-[6px] hover:bg-black/[0.04] cursor-pointer"
              onClick={onClose}
            >
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        {!item || !isMailingList ? (
          <div className="p-8 text-[13px] text-[#6E6E73] leading-[1.6]">
            {tr("请在左侧队列中选择一条")} <strong className="text-[#1D1D1F]">Mailing List</strong>{" "}
            {tr("补丁系列以编排 Cover Letter、调序 Commit 和运行发包前预检。")}
          </div>
        ) : (
          <>
            <div className="px-5 py-2.5 hairline-b flex flex-wrap items-center justify-between gap-3 bg-white/55 shrink-0">
              <div className="seg-track" role="tablist" aria-label={tr("发包准备步骤")}>
                {SECTION_ITEMS.map(({ id, label, Icon }) => (
                  <button
                    key={id}
                    type="button"
                    role="tab"
                    aria-selected={section === id}
                    className={`seg-btn inline-flex items-center gap-1.5 ${
                      section === id ? "active" : ""
                    }`}
                    onClick={() => setSection(id)}
                  >
                    <Icon className="w-3.5 h-3.5" />
                    <span>{label}</span>
                  </button>
                ))}
              </div>

              {isHydratedForItem && prepQuery.data && (
                <div className="flex items-center gap-1.5">
                  <ToolStatusPill name="b4" status={prepQuery.data.tools.b4} />
                  <ToolStatusPill
                    name="get_maintainer.pl"
                    status={prepQuery.data.tools.get_maintainer}
                  />
                  <ToolStatusPill
                    name="checkpatch.pl"
                    status={prepQuery.data.tools.checkpatch}
                  />
                </div>
              )}
            </div>

            <div className="flex-1 overflow-y-auto p-5 space-y-4 bg-white/40">
              {statusError && (
                <div
                  role="alert"
                  className="px-3.5 py-2 rounded-[8px] bg-[#FFF1F0] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
                >
                  {statusError}
                </div>
              )}
              {statusNotice && (
                <div
                  role="status"
                  className="px-3.5 py-2 rounded-[8px] bg-[#F5F5F7] border border-black/[0.06] text-[12px] text-[#1D1D1F]"
                >
                  {statusNotice}
                </div>
              )}
              {prepQuery.isError && (
                <div
                  role="alert"
                  className="px-3.5 py-2 rounded-[8px] bg-[#FFF1F0] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
                >
                  {prepQuery.error instanceof Error
                    ? prepQuery.error.message
                    : tr("加载系列准备状态失败")}
                </div>
              )}

              {!isHydratedForItem && !prepQuery.isError && (
                <div className="px-3.5 py-2 rounded-[8px] bg-[#F5F5F7] border border-black/[0.06] text-[12px] text-[#6E6E73]">
                  {tr("正在加载系列准备状态…")}
                </div>
              )}

              {isHydratedForItem && prepQuery.data && !worktreeAvailable && (
                <div className="px-3.5 py-2.5 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 text-[12px] text-[#8A4B00]">
                  {tr("当前条目尚未准备隔离 Worktree（")}{prepQuery.data.worktree_reason ?? tr("请先准备 Worktree")}{tr("）。 您仍可提前编辑并保存 Cover Letter 草稿；调序、收件人解析、checkpatch 与 Dry-Run 预检需要已准备的 Worktree。")}
                </div>
              )}

              {section === "cover" && (
                <div className="space-y-4">
                  <div className="grid grid-cols-1 md:grid-cols-[1fr_100px_180px] gap-3">
                    <label className="block space-y-1">
                      <span className="text-[11.5px] font-medium text-[#6E6E73]">
                        Subject（0/N）
                      </span>
                      <input
                        type="text"
                        value={subject}
                        disabled={!isHydratedForItem}
                        onChange={(e) => {
                          setSubject(e.target.value);
                          setCoverDirty(true);
                          invalidateSeriesPreflight();
                        }}
                        placeholder={tr("系列标题，例如 sched/fair: fix load tracking")}
                        className="w-full h-[34px] px-3 rounded-[8px] bg-white border border-black/[0.1] text-[13px] text-[#1D1D1F] focus:outline-none focus:border-[#0071E3] disabled:opacity-60"
                      />
                    </label>
                    <label className="block space-y-1">
                      <span className="text-[11.5px] font-medium text-[#6E6E73]">
                        {tr("版本 (vN)")}
                      </span>
                      <input
                        type="number"
                        min={1}
                        value={version}
                        disabled={!isHydratedForItem}
                        onChange={(e) => {
                          const parsed = Number.parseInt(e.target.value, 10);
                          setVersion(Number.isFinite(parsed) && parsed >= 1 ? parsed : 1);
                          setCoverDirty(true);
                          invalidateSeriesPreflight();
                        }}
                        className="w-full h-[34px] px-3 rounded-[8px] bg-white border border-black/[0.1] text-[13px] font-mono-code text-[#1D1D1F] focus:outline-none focus:border-[#0071E3] disabled:opacity-60"
                      />
                    </label>
                    <label className="block space-y-1">
                      <span className="text-[11.5px] font-medium text-[#6E6E73]">
                        {tr("Base Ref（可选）")}
                      </span>
                      <input
                        type="text"
                        value={baseRef}
                        disabled={!isHydratedForItem}
                        onChange={(e) => {
                          setBaseRef(e.target.value);
                          setCoverDirty(true);
                          invalidateSeriesPreflight();
                        }}
                        placeholder={prepQuery.data?.base_commit?.slice(0, 12) ?? "HEAD~N"}
                        className="w-full h-[34px] px-3 rounded-[8px] bg-white border border-black/[0.1] text-[12.5px] font-mono-code text-[#1D1D1F] focus:outline-none focus:border-[#0071E3] disabled:opacity-60"
                      />
                    </label>
                  </div>

                  <div className="space-y-1.5">
                    <div className="flex items-center justify-between text-[11.5px]">
                      <span className="font-medium text-[#6E6E73]">
                        {tr("Cover Letter 正文（72 列纯文本）")}
                      </span>
                      <span
                        className={
                          longLineCount > 0 ? "text-[#9A5B00]" : "text-[#86868B]"
                        }
                      >
                        {longLineCount > 0
                          ? tr("{0} 行超过 72 列", longLineCount)
                          : tr("全部行符合 72 列规范")}
                      </span>
                    </div>
                    <div className="relative rounded-[8px] bg-white border border-black/[0.1] overflow-x-auto">
                      <div
                        aria-hidden="true"
                        className="pointer-events-none absolute top-0 bottom-0 border-l border-dashed border-[#0071E3]/30"
                        style={{ left: "calc(12px + 72ch)" }}
                      />
                      <textarea
                        aria-label={tr("Cover Letter 正文")}
                        value={body72}
                        disabled={!isHydratedForItem}
                        onChange={(e) => {
                          setBody72(e.target.value);
                          setCoverDirty(true);
                          invalidateSeriesPreflight();
                        }}
                        rows={10}
                        spellCheck={false}
                        placeholder={tr("概述本补丁系列的动机、背景、设计取舍与测试情况…")}
                        className="relative w-full min-w-[76ch] p-3 bg-transparent font-mono-code text-[12.5px] leading-[1.55] text-[#1D1D1F] focus:outline-none resize-y disabled:opacity-60"
                      />
                    </div>
                  </div>

                  <div className="space-y-2">
                    <div className="flex items-center justify-between">
                      <span className="text-[11.5px] font-medium text-[#6E6E73]">
                        {tr("跨版本 Changelog")}
                      </span>
                      <button
                        type="button"
                        disabled={!isHydratedForItem}
                        className="inline-flex items-center gap-1 px-2.5 py-1 rounded-[6px] text-[11.5px] font-medium text-[#1D1D1F] bg-[#F5F5F7] hover:bg-[#EAEAEF] cursor-pointer disabled:opacity-40"
                        onClick={addChangelogRow}
                      >
                        <Plus className="w-3 h-3" />
                        <span>{tr("添加版本")}</span>
                      </button>
                    </div>
                    {changelog.length === 0 ? (
                      <p className="text-[12px] text-[#86868B]">
                        {tr("暂无跨版本变更记录。")}
                      </p>
                    ) : (
                      <div className="space-y-2">
                        {changelog.map((entry, idx) => (
                          <div key={entry.id} className="flex items-start gap-2">
                            <input
                              type="text"
                              aria-label={tr("Changelog 版本 {0}", idx + 1)}
                              value={entry.version}
                              disabled={!isHydratedForItem}
                              onChange={(e) =>
                                updateChangelogRow(entry.id, {
                                  version: e.target.value,
                                })
                              }
                              className="w-[84px] h-[34px] px-2.5 rounded-[7px] bg-white border border-black/[0.1] font-mono-code text-[12px] text-[#1D1D1F] disabled:opacity-60"
                            />
                            <textarea
                              aria-label={tr("Changelog 说明 {0}", idx + 1)}
                              rows={2}
                              value={entry.notes}
                              disabled={!isHydratedForItem}
                              onChange={(e) =>
                                updateChangelogRow(entry.id, {
                                  notes: e.target.value,
                                })
                              }
                              placeholder={tr("例如：- Address Palmer's comment on fence ordering")}
                              className="flex-1 p-2 rounded-[7px] bg-white border border-black/[0.1] font-mono-code text-[12px] text-[#1D1D1F] resize-y disabled:opacity-60"
                            />
                            <button
                              type="button"
                              aria-label={tr("删除 Changelog 条目 {0}", idx + 1)}
                              disabled={!isHydratedForItem}
                              className="p-2 text-[#86868B] hover:text-[#CF222E] cursor-pointer disabled:opacity-40"
                              onClick={() => removeChangelogRow(entry.id)}
                            >
                              <Trash2 className="w-3.5 h-3.5" />
                            </button>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>

                  <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                    <label className="block space-y-1">
                      <span className="text-[11.5px] font-medium text-[#6E6E73]">
                        {tr("To（每行一个地址）")}
                      </span>
                      <textarea
                        aria-label={tr("To 收件人列表")}
                        rows={3}
                        value={toText}
                        disabled={!isHydratedForItem}
                        onChange={(e) => {
                          setToText(e.target.value);
                          setCoverDirty(true);
                          invalidateSeriesPreflight();
                        }}
                        placeholder="Linus Torvalds <torvalds@linux-foundation.org>"
                        className="w-full p-2.5 rounded-[8px] bg-white border border-black/[0.1] font-mono-code text-[12px] text-[#1D1D1F] resize-y disabled:opacity-60"
                      />
                    </label>
                    <label className="block space-y-1">
                      <span className="text-[11.5px] font-medium text-[#6E6E73]">
                        {tr("Cc（每行一个地址）")}
                      </span>
                      <textarea
                        aria-label={tr("Cc 收件人列表")}
                        rows={3}
                        value={ccText}
                        disabled={!isHydratedForItem}
                        onChange={(e) => {
                          setCcText(e.target.value);
                          setCoverDirty(true);
                          invalidateSeriesPreflight();
                        }}
                        placeholder="linux-kernel@vger.kernel.org"
                        className="w-full p-2.5 rounded-[8px] bg-white border border-black/[0.1] font-mono-code text-[12px] text-[#1D1D1F] resize-y disabled:opacity-60"
                      />
                    </label>
                  </div>

                  <div className="flex items-center justify-end gap-2 pt-1">
                    {coverDirty && isHydratedForItem && (
                      <span className="text-[11.5px] text-[#9A5B00]">
                        {tr("有未保存修改")}
                      </span>
                    )}
                    <button
                      type="button"
                      disabled={!isHydratedForItem || saveCoverMutation.isPending}
                      className="px-4 py-1.5 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12.5px] font-medium cursor-pointer disabled:opacity-40"
                      onClick={() => saveCoverMutation.mutate(itemId)}
                    >
                      {saveCoverMutation.isPending ? tr("保存中…") : tr("保存 Cover Letter 草稿")}
                    </button>
                  </div>
                </div>
              )}

              {section === "reorder" && (
                <div className="space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-[12.5px] text-[#6E6E73]">
                      {tr("在隔离 Worktree 内通过受校验的顺序重放调整补丁顺序（严格校验 Commit 集合排列与最终树一致）。")}
                    </p>
                    <button
                      type="button"
                      disabled={
                        !isHydratedForItem ||
                        !worktreeAvailable ||
                        !reorderDirty ||
                        reorderMutation.isPending
                      }
                      className="px-3.5 py-1.5 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12px] font-medium cursor-pointer disabled:opacity-40 shrink-0"
                      onClick={() =>
                        reorderMutation.mutate({
                          targetItemId: itemId,
                          oids: orderedCommits.map((c) => c.oid),
                        })
                      }
                    >
                      {reorderMutation.isPending ? tr("调序中…") : tr("应用新顺序")}
                    </button>
                  </div>

                  {orderedCommits.length === 0 ? (
                    <div className="rounded-[10px] border border-black/[0.06] bg-white/70 p-6 text-[12.5px] text-[#86868B] text-center">
                      {worktreeAvailable
                        ? tr("当前 base_commit..HEAD 范围内没有可调序的补丁提交。")
                        : tr("请先准备该条目的隔离 Worktree 以读取补丁提交。")}
                    </div>
                  ) : (
                    <ol className="space-y-2" aria-label={tr("补丁提交顺序列表")}>
                      {orderedCommits.map((commit, idx) => (
                        <li
                          key={commit.oid}
                          className="rounded-[9px] bg-white border border-black/[0.07] px-3.5 py-2.5 flex items-center justify-between gap-3"
                        >
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2 text-[12px]">
                              <span className="font-mono-code text-[#86868B] shrink-0">
                                [{commit.index}/{commit.total}]
                              </span>
                              <span className="font-mono-code text-[#0058B3] shrink-0">
                                {commit.oid.slice(0, 10)}
                              </span>
                              <span className="font-medium text-[#1D1D1F] truncate">
                                {commit.subject}
                              </span>
                            </div>
                            <div className="mt-1 flex flex-wrap items-center gap-2 text-[11.5px] text-[#6E6E73]">
                              <span>{commit.author}</span>
                              {commit.trailers.map((t, tIdx) => (
                                <span
                                  key={`${commit.oid}-${t.key}-${tIdx}`}
                                  className="px-1.5 py-0.5 rounded bg-[#F5F5F7] font-mono-code text-[10.5px] text-[#6E6E73]"
                                >
                                  {t.key}: {t.value}
                                </span>
                              ))}
                            </div>
                          </div>

                          <div className="flex items-center gap-1 shrink-0">
                            <button
                              type="button"
                              aria-label={tr("上移补丁 {0}", commit.subject)}
                              disabled={idx === 0 || reorderMutation.isPending}
                              className="p-1.5 rounded-[6px] border border-black/[0.08] text-[#1D1D1F] hover:bg-[#F5F5F7] disabled:opacity-30 cursor-pointer"
                              onClick={() => moveCommit(idx, -1)}
                            >
                              <ArrowUp className="w-3.5 h-3.5" />
                            </button>
                            <button
                              type="button"
                              aria-label={tr("下移补丁 {0}", commit.subject)}
                              disabled={
                                idx === orderedCommits.length - 1 ||
                                reorderMutation.isPending
                              }
                              className="p-1.5 rounded-[6px] border border-black/[0.08] text-[#1D1D1F] hover:bg-[#F5F5F7] disabled:opacity-30 cursor-pointer"
                              onClick={() => moveCommit(idx, 1)}
                            >
                              <ArrowDown className="w-3.5 h-3.5" />
                            </button>
                          </div>
                        </li>
                      ))}
                    </ol>
                  )}
                </div>
              )}

              {section === "maintainers" && (
                <div className="space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-[12.5px] text-[#6E6E73]">
                      {tr("仅运行 Worktree 内的")} <code className="font-mono-code">scripts/get_maintainer.pl</code> {tr("并去重解析 To / Cc。")}
                    </p>
                    <div className="flex items-center gap-2 shrink-0">
                      {maintainers?.available && (
                        <button
                          type="button"
                          disabled={!isHydratedForItem}
                          className="px-3 py-1.5 rounded-[8px] bg-[#F5F5F7] hover:bg-[#EAEAEF] text-[#1D1D1F] text-[12px] font-medium cursor-pointer disabled:opacity-40"
                          onClick={applyMaintainersToDraft}
                        >
                          {tr("合并到 Cover Letter")}
                        </button>
                      )}
                      <button
                        type="button"
                        disabled={
                          !isHydratedForItem ||
                          !worktreeAvailable ||
                          maintainersMutation.isPending
                        }
                        className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12px] font-medium cursor-pointer disabled:opacity-40"
                        onClick={() => maintainersMutation.mutate(itemId)}
                      >
                        <Play className="w-3 h-3" />
                        <span>
                          {maintainersMutation.isPending
                            ? tr("解析中…")
                            : tr("运行 get_maintainer.pl")}
                        </span>
                      </button>
                    </div>
                  </div>

                  {maintainers && !maintainers.available && (
                    <div className="rounded-[9px] bg-[#F5F5F7] border border-black/[0.06] p-4 text-[12.5px] text-[#6E6E73]">
                      {tr("不可用：")}{maintainers.reason ?? tr("仓库未包含 scripts/get_maintainer.pl")}
                    </div>
                  )}

                  {maintainers && maintainers.available && (
                    <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                      <div className="rounded-[9px] bg-white border border-black/[0.07] p-3.5 space-y-2">
                        <h3 className="text-[12px] font-semibold text-[#1D1D1F]">
                          To ({maintainers.to.length})
                        </h3>
                        {maintainers.to.length === 0 ? (
                          <p className="text-[12px] text-[#86868B]">{tr("无 Maintainer 条目")}</p>
                        ) : (
                          <ul className="space-y-1.5 text-[12px]">
                            {maintainers.to.map((r) => (
                              <li key={r.email} className="space-y-0.5">
                                <div className="font-mono-code text-[#1D1D1F] break-all">
                                  {r.formatted}
                                </div>
                                {r.roles.length > 0 && (
                                  <div className="text-[11px] text-[#6E6E73]">
                                    {r.roles.join(" · ")}
                                  </div>
                                )}
                              </li>
                            ))}
                          </ul>
                        )}
                      </div>

                      <div className="rounded-[9px] bg-white border border-black/[0.07] p-3.5 space-y-2">
                        <h3 className="text-[12px] font-semibold text-[#1D1D1F]">
                          Cc ({maintainers.cc.length})
                        </h3>
                        {maintainers.cc.length === 0 ? (
                          <p className="text-[12px] text-[#86868B]">{tr("无 Cc 条目")}</p>
                        ) : (
                          <ul className="space-y-1.5 text-[12px]">
                            {maintainers.cc.map((r) => (
                              <li key={r.email} className="space-y-0.5">
                                <div className="font-mono-code text-[#1D1D1F] break-all">
                                  {r.formatted}
                                </div>
                                {r.roles.length > 0 && (
                                  <div className="text-[11px] text-[#6E6E73]">
                                    {r.roles.join(" · ")}
                                  </div>
                                )}
                              </li>
                            ))}
                          </ul>
                        )}
                      </div>
                    </div>
                  )}
                </div>
              )}

              {section === "checkpatch" && (
                <div className="space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <p className="text-[12.5px] text-[#6E6E73]">
                      {tr("仅运行 Worktree 内的")} <code className="font-mono-code">scripts/checkpatch.pl --strict --no-tree</code>。
                    </p>
                    <button
                      type="button"
                      disabled={
                        !isHydratedForItem ||
                        !worktreeAvailable ||
                        checkpatchMutation.isPending
                      }
                      className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12px] font-medium cursor-pointer disabled:opacity-40 shrink-0"
                      onClick={() => checkpatchMutation.mutate(itemId)}
                    >
                      <Play className="w-3 h-3" />
                      <span>
                        {checkpatchMutation.isPending
                          ? tr("检查中…")
                          : tr("运行 checkpatch.pl")}
                      </span>
                    </button>
                  </div>

                  {checkpatch && !checkpatch.available && (
                    <div className="rounded-[9px] bg-[#F5F5F7] border border-black/[0.06] p-4 text-[12.5px] text-[#6E6E73]">
                      {tr("不可用：")}{checkpatch.reason ?? tr("仓库未包含 scripts/checkpatch.pl")}
                    </div>
                  )}

                  {checkpatch && checkpatch.available && (
                    <div className="space-y-2.5">
                      <div className="flex flex-wrap items-center gap-2 text-[12px]">
                        <span className="px-2 py-0.5 rounded bg-[#F5F5F7] text-[#1D1D1F]">
                          {tr("已检")} {checkpatch.patches_checked} {tr("个补丁")}
                        </span>
                        <span className="px-2 py-0.5 rounded bg-[#FFF1F0] text-[#CF222E]">
                          ERROR: {checkpatch.error_count}
                        </span>
                        <span className="px-2 py-0.5 rounded bg-[#FFF8EB] text-[#9A5B00]">
                          WARNING: {checkpatch.warning_count}
                        </span>
                        <span className="px-2 py-0.5 rounded bg-[#F0F7FF] text-[#0058B3]">
                          CHECK: {checkpatch.check_count}
                        </span>
                      </div>

                      {checkpatch.diagnostics.length === 0 ? (
                        <div className="rounded-[9px] bg-[#F2FBF4] border border-[#34C759]/25 p-4 text-[12.5px] text-[#1A7F37] flex items-center gap-2">
                          <CheckCircle2 className="w-4 h-4" />
                          <span>{tr("未发现 style 诊断问题。")}</span>
                        </div>
                      ) : (
                        <ul className="space-y-2">
                          {checkpatch.diagnostics.map((d, idx) => (
                            <li
                              key={`${d.patch_index}-${d.rule ?? "diag"}-${idx}`}
                              className="rounded-[9px] bg-white border border-black/[0.07] px-3.5 py-2.5 space-y-1"
                            >
                              <div className="flex flex-wrap items-center gap-2 text-[11.5px]">
                                <span
                                  className={`px-1.5 py-0.5 rounded border font-mono-code uppercase text-[10.5px] ${severityBadgeClass(
                                    d.severity,
                                  )}`}
                                >
                                  {d.severity}
                                </span>
                                <span className="font-mono-code text-[#6E6E73]">
                                  Patch #{d.patch_index}
                                </span>
                                {d.file && (
                                  <span className="font-mono-code text-[#1D1D1F]">
                                    {d.file}
                                    {d.line !== undefined ? `:${d.line}` : ""}
                                  </span>
                                )}
                                {d.rule && (
                                  <span className="font-mono-code text-[#86868B]">
                                    {d.rule}
                                  </span>
                                )}
                              </div>
                              <p className="text-[12.5px] text-[#1D1D1F]">
                                {d.message}
                              </p>
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  )}
                </div>
              )}

              {section === "preflight" && (
                <div className="space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <p className="text-[12.5px] text-[#6E6E73]">
                      {tr("生成不可变")} <code className="font-mono-code">OutboundPayloadDto::MailingListSeries</code>{" "}
                      {tr("快照与 SHA-256 摘要并写入")} <code className="font-mono-code">audit_log</code>{tr("，通过后可进入 Gate 3 确认发信。")}
                    </p>
                    <div className="flex items-center gap-2 shrink-0">
                      <button
                        type="button"
                        disabled={
                          !isHydratedForItem ||
                          !worktreeAvailable ||
                          preflightMutation.isPending
                        }
                        className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[12px] font-medium cursor-pointer disabled:opacity-40"
                        onClick={() =>
                          preflightMutation.mutate({
                            targetItemId: itemId,
                            saveBeforeRun: coverDirty,
                          })
                        }
                      >
                        <ShieldCheck className="w-3.5 h-3.5" />
                        <span>
                          {preflightMutation.isPending
                            ? tr("预检中…")
                            : coverDirty
                              ? tr("保存并运行预检 Dry-Run")
                              : tr("运行预检 Dry-Run")}
                        </span>
                      </button>
                      <button
                        type="button"
                        disabled={
                          !isHydratedForItem ||
                          !worktreeAvailable ||
                          preflightMutation.isPending ||
                          (preflight !== null && !preflight.ok && !coverDirty && !reorderDirty)
                        }
                        className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-[8px] bg-[#0071E3] hover:bg-[#0062C4] text-white text-[12px] font-medium cursor-pointer disabled:opacity-40"
                        onClick={handleOpenSeriesSendConfirm}
                      >
                        <Send className="w-3.5 h-3.5" />
                        <span>{tr("预检并发送系列")}</span>
                      </button>
                    </div>
                  </div>

                  {coverDirty && isHydratedForItem && (
                    <div className="px-3.5 py-2 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 text-[12px] text-[#8A4B00]">
                      {tr("检测到未保存的 Cover Letter 修改，点击运行预检时将先自动保存草稿，避免预览过期内容。")}
                    </div>
                  )}

                  {preflight && (
                    <div className="space-y-3">
                      <dl className="rounded-[9px] bg-white border border-black/[0.07] p-4 grid grid-cols-1 md:grid-cols-2 gap-3 text-[12px]">
                        <div>
                          <dt className="text-[#86868B]">{tr("预检结果")}</dt>
                          <dd
                            className={`font-semibold mt-0.5 ${
                              preflight.ok ? "text-[#1A7F37]" : "text-[#CF222E]"
                            }`}
                          >
                            {preflight.ok ? tr("PASS（可进入人工确认）") : tr("BLOCKED（需修复错误）")}
                          </dd>
                        </div>
                        <div>
                          <dt className="text-[#86868B]">Audit Snapshot ID</dt>
                          <dd className="font-mono-code text-[#1D1D1F] mt-0.5">
                            #{preflight.dry_run_audit_id}
                          </dd>
                        </div>
                        <div className="md:col-span-2">
                          <dt className="text-[#86868B]">Payload SHA-256</dt>
                          <dd className="font-mono-code text-[11.5px] text-[#1D1D1F] break-all mt-0.5">
                            {preflight.payload_sha256}
                          </dd>
                        </div>
                      </dl>

                      {preflight.errors.length > 0 && (
                        <div className="rounded-[9px] bg-[#FFF1F0] border border-[#CF222E]/20 p-3.5 space-y-1.5">
                          <h3 className="text-[12px] font-semibold text-[#7C1D24]">
                            {tr("错误 (")}{preflight.errors.length})
                          </h3>
                          {preflight.errors.map((err, idx) => (
                            <div
                              key={`${err.code}-${err.field}-${idx}`}
                              className="text-[12px] text-[#7C1D24]"
                            >
                              <code className="font-mono-code">{err.field}</code>:{" "}
                              {err.message}
                            </div>
                          ))}
                        </div>
                      )}

                      {preflight.warnings.length > 0 && (
                        <div className="rounded-[9px] bg-[#FFF8EB] border border-[#FF9500]/25 p-3.5 space-y-1.5">
                          <h3 className="text-[12px] font-semibold text-[#8A4B00]">
                            {tr("警告 (")}{preflight.warnings.length})
                          </h3>
                          {preflight.warnings.map((warn, idx) => (
                            <div
                              key={`${warn.code}-${warn.field}-${idx}`}
                              className="text-[12px] text-[#8A4B00]"
                            >
                              <code className="font-mono-code">{warn.field}</code>:{" "}
                              {warn.message}
                            </div>
                          ))}
                        </div>
                      )}

                      {preflight.payload.kind === "mailing_list_series" && (
                        <div className="rounded-[9px] bg-white border border-black/[0.07] p-3.5 space-y-2">
                          <h3 className="text-[12px] font-semibold text-[#1D1D1F]">
                            {tr("只读系列载荷预览（")}{preflight.payload.patches.length} {tr("个补丁）")}
                          </h3>
                          {preflight.payload.cover_letter && (
                            <pre className="p-2.5 rounded-[7px] bg-[#F7F7F9] font-mono-code text-[11.5px] leading-[1.5] text-[#1D1D1F] overflow-x-auto whitespace-pre-wrap">
                              {preflight.payload.cover_letter}
                            </pre>
                          )}
                          <ul className="space-y-1 text-[12px] font-mono-code text-[#6E6E73]">
                            {preflight.payload.patches.map((p) => (
                              <li key={p.index}>
                                [{p.index}/
                                {preflight.payload.kind === "mailing_list_series"
                                  ? preflight.payload.patches.length
                                  : 0}
                                ] {p.subject}
                              </li>
                            ))}
                          </ul>
                        </div>
                      )}
                    </div>
                  )}

                  {lastDelivery && (
                    <div
                      aria-label={tr("本次系列发送结果")}
                      className={`rounded-[9px] border p-3.5 space-y-2 text-[12px] ${
                        lastDelivery.status === "sent"
                          ? "border-[#34C759]/30 bg-[#F2FBF4]"
                          : "border-[#FF9500]/35 bg-[#FFF8EB]"
                      }`}
                    >
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <span className="font-semibold text-[#1D1D1F]">
                          {tr("投递状态：")}{lastDelivery.status}（{lastDelivery.sent_count}/
                          {lastDelivery.total_messages} {tr("已发送 ·")}{" "}
                          {lastDelivery.transport === "b4_send"
                            ? "b4 send"
                            : "git send-email"}
                          ）
                        </span>
                        {lastDelivery.status === "partial_failure" && (
                          <button
                            type="button"
                            disabled={resumingDeliveryId === lastDelivery.id}
                            className="inline-flex items-center gap-1.5 px-3 py-1 rounded-[7px] bg-[#1D1D1F] hover:bg-[#0071E3] text-white text-[11.5px] font-medium cursor-pointer disabled:opacity-50"
                            onClick={() =>
                              void handleOpenSeriesResumeConfirm(lastDelivery)
                            }
                          >
                            <Play className="w-3 h-3" />
                            <span>
                              {resumingDeliveryId === lastDelivery.id
                                ? tr("正在准备续发…")
                                : tr("继续发送未成功补丁 (Resume)")}
                            </span>
                          </button>
                        )}
                      </div>
                      {lastDelivery.error_summary && (
                        <p className="text-[#7C1D24]">
                          {lastDelivery.error_summary}
                        </p>
                      )}
                      <ul className="space-y-1 font-mono-code text-[11.5px]">
                        {lastDelivery.messages.map((m) => (
                          <li
                            key={m.id}
                            className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[#1D1D1F]"
                          >
                            <span className="text-[#6E6E73]">{m.label}</span>
                            <span>[{m.status}]</span>
                            <span>{m.subject}</span>
                            {m.error_message && (
                              <span className="text-[#CF222E]">
                                — {m.error_message}
                              </span>
                            )}
                          </li>
                        ))}
                      </ul>
                    </div>
                  )}

                  <MailDeliveryHistory
                    title={tr("系列发信历史记录")}
                    deliveries={deliveries}
                    isLoading={deliveriesQuery.isLoading}
                    isError={deliveriesQuery.isError}
                    errorMessage={
                      deliveriesQuery.error instanceof Error
                        ? deliveriesQuery.error.message
                        : null
                    }
                    resumingDeliveryId={resumingDeliveryId}
                    defaultExpandedId={lastDelivery?.id ?? null}
                    onRefresh={() => void deliveriesQuery.refetch()}
                    onResumeDelivery={(delivery) =>
                      void handleOpenSeriesResumeConfirm(delivery)
                    }
                  />
                </div>
              )}
            </div>
          </>
        )}
      </div>

      {confirmSession && (
        <OutboundConfirmModal
          open={true}
          title={
            confirmSession.mode === "resume"
              ? tr("确认继续发送未成功补丁 (Resume)")
              : tr("确认发送补丁系列")
          }
          payload={confirmSession.payload}
          options={confirmSession.options}
          preflight={confirmSession.preflight}
          initialTransport={confirmSession.transport}
          allowTransportChoice={confirmSession.mode === "send"}
          b4Available={b4Available}
          isResume={confirmSession.mode === "resume"}
          resumeDeliveryId={confirmSession.resumeDeliveryId ?? null}
          onClose={() => setConfirmSession(null)}
          onExecute={handleExecuteSeriesConfirmed}
        />
      )}
    </div>
  );
}
